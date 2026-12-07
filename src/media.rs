//! Reads "what's playing" from Windows' media controls (the same info shown in
//! the volume flyout). Chrome and Edge report YouTube Music there, and so do
//! Spotify and most other players.

use std::sync::{mpsc, Arc, Mutex};
use std::time::SystemTime;

use eframe::egui;

#[derive(Clone, Default)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    /// Playback position (seconds) as of `position_at`.
    pub position_secs: f64,
    pub duration_secs: f64,
    pub position_at: Option<SystemTime>,
    /// Raw album-art image bytes (PNG/JPEG) and an id that changes when the art does.
    pub art: Option<Arc<Vec<u8>>>,
    pub art_id: u64,
}

impl Track {
    /// Estimated position right now, advancing smoothly between polls.
    pub fn current_position(&self) -> f64 {
        let mut pos = self.position_secs;
        if self.playing {
            if let Some(at) = self.position_at {
                if let Ok(elapsed) = SystemTime::now().duration_since(at) {
                    let elapsed = elapsed.as_secs_f64();
                    if elapsed < self.duration_secs {
                        pos += elapsed;
                    }
                }
            }
        }
        pos.clamp(0.0, self.duration_secs.max(0.0))
    }
}

pub enum MediaCmd {
    PlayPause,
    Next,
    Previous,
}

/// Starts the background thread that polls the current media session.
/// Returns a sender for play/pause/skip commands.
pub fn spawn(shared: Arc<Mutex<Option<Track>>>, ctx: egui::Context) -> mpsc::Sender<MediaCmd> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        #[cfg(windows)]
        imp::run(shared, ctx, rx);

        #[cfg(not(windows))]
        {
            let _ = (shared, ctx, rx);
        }
    });
    tx
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };
    use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

    pub fn run(
        shared: Arc<Mutex<Option<Track>>>,
        ctx: egui::Context,
        rx: mpsc::Receiver<MediaCmd>,
    ) {
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }

        let manager = loop {
            match Manager::RequestAsync().and_then(|op| op.get()) {
                Ok(m) => break m,
                Err(_) => std::thread::sleep(Duration::from_secs(5)),
            }
        };

        let mut last_key = String::new();
        let mut art: Option<Arc<Vec<u8>>> = None;
        let mut art_id = 0u64;

        loop {
            // Wait up to 1s for a button press, then refresh either way.
            match rx.recv_timeout(Duration::from_millis(1000)) {
                Ok(cmd) => {
                    if let Ok(session) = manager.GetCurrentSession() {
                        let _ = send_cmd(&session, cmd);
                    }
                    // Give the player a moment to react before re-reading.
                    std::thread::sleep(Duration::from_millis(250));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }

            let track = manager
                .GetCurrentSession()
                .ok()
                .and_then(|s| read_session(&s, &mut last_key, &mut art, &mut art_id).ok());

            *shared.lock().unwrap() = track;
            ctx.request_repaint();
        }
    }

    fn read_session(
        s: &Session,
        last_key: &mut String,
        art: &mut Option<Arc<Vec<u8>>>,
        art_id: &mut u64,
    ) -> windows::core::Result<Track> {
        let props = s.TryGetMediaPropertiesAsync()?.get()?;
        let title = props.Title()?.to_string();
        let artist = props.Artist()?.to_string();
        let album = props.AlbumTitle()?.to_string();

        // New song -> drop the old album art.
        let key = format!("{title}\u{1f}{artist}");
        if key != *last_key {
            *last_key = key;
            *art = None;
        }

        // Browsers often send the artwork a moment after the title, so keep
        // trying until we have it.
        if art.is_none() {
            if let Ok(reference) = props.Thumbnail() {
                if let Ok(bytes) = read_stream(&reference) {
                    if !bytes.is_empty() {
                        *art_id += 1;
                        *art = Some(Arc::new(bytes));
                    }
                }
            }
        }

        let playing = s.GetPlaybackInfo()?.PlaybackStatus()? == Status::Playing;
        let (position_secs, duration_secs, position_at) =
            timeline(s).unwrap_or((0.0, 0.0, None));

        Ok(Track {
            title,
            artist,
            album,
            playing,
            position_secs,
            duration_secs,
            position_at,
            art: art.clone(),
            art_id: *art_id,
        })
    }

    fn timeline(s: &Session) -> windows::core::Result<(f64, f64, Option<SystemTime>)> {
        let t = s.GetTimelineProperties()?;
        let start = t.StartTime()?.Duration;
        let end = t.EndTime()?.Duration;
        let pos = t.Position()?.Duration;

        // Windows timestamps are 100ns ticks since 1601-01-01.
        const EPOCH_DIFF: i64 = 116_444_736_000_000_000;
        let updated = t.LastUpdatedTime()?.UniversalTime;
        let at = (updated > EPOCH_DIFF)
            .then(|| UNIX_EPOCH + Duration::from_nanos((updated - EPOCH_DIFF) as u64 * 100));

        Ok(((pos - start) as f64 / 1e7, (end - start) as f64 / 1e7, at))
    }

    fn read_stream(reference: &IRandomAccessStreamReference) -> windows::core::Result<Vec<u8>> {
        let stream = reference.OpenReadAsync()?.get()?;
        let size = stream.Size()? as u32;
        if size == 0 {
            return Ok(Vec::new());
        }
        let reader = DataReader::CreateDataReader(&stream)?;
        reader.LoadAsync(size)?.get()?;
        let mut buf = vec![0u8; size as usize];
        reader.ReadBytes(&mut buf)?;
        Ok(buf)
    }

    fn send_cmd(s: &Session, cmd: MediaCmd) -> windows::core::Result<()> {
        let op = match cmd {
            MediaCmd::PlayPause => s.TryTogglePlayPauseAsync()?,
            MediaCmd::Next => s.TrySkipNextAsync()?,
            MediaCmd::Previous => s.TrySkipPreviousAsync()?,
        };
        op.get()?;
        Ok(())
    }
}

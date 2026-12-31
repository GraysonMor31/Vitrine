//! What is playing, as Windows knows it from the players and browsers that
//! report to its own media controls. Every call here may wait, so it belongs on
//! a background thread.

use std::sync::Arc;

use windows::core::Result;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};

/// Cover pictures past this are not worth holding.
const ART_LIMIT: u64 = 4 * 1024 * 1024;
/// Some players report a track before its picture.
const ART_TRIES: u32 = 5;

#[derive(Clone, Debug)]
pub struct NowPlaying {
    /// The application id of the player.
    pub app: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub can_previous: bool,
    pub can_next: bool,
    /// The cover, as the player supplies it: a PNG or JPEG.
    pub art: Option<Arc<Vec<u8>>>,
}

impl PartialEq for NowPlaying {
    fn eq(&self, other: &Self) -> bool {
        let same_art = match (&self.art, &other.art) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        same_art
            && self.app == other.app
            && self.title == other.title
            && self.artist == other.artist
            && self.playing == other.playing
            && self.can_previous == other.can_previous
            && self.can_next == other.can_next
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Command {
    PlayPause,
    Next,
    Previous,
}

#[derive(Default)]
pub struct Media {
    manager: Option<Manager>,
    /// The track the picture below belongs to.
    track: String,
    art: Option<Arc<Vec<u8>>>,
    tries: u32,
}

impl Media {
    fn session(&mut self) -> Option<Session> {
        if self.manager.is_none() {
            self.manager = Manager::RequestAsync().and_then(|request| request.join()).ok();
        }
        self.manager.as_ref()?.GetCurrentSession().ok()
    }

    /// `None` when nothing is playing or paused.
    pub fn read(&mut self) -> Option<NowPlaying> {
        let session = self.session()?;
        let playback = session.GetPlaybackInfo().ok()?;
        let status = playback.PlaybackStatus().ok()?;
        if status == Status::Closed {
            return None;
        }
        let properties = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
        let title = properties.Title().ok()?.to_string();
        if title.is_empty() {
            return None;
        }
        let app = session.SourceAppUserModelId().unwrap_or_default().to_string();
        let artist = properties.Artist().unwrap_or_default().to_string();

        let track = format!("{app}\n{title}\n{artist}");
        if track != self.track {
            self.track = track;
            self.art = None;
            self.tries = 0;
        }
        if self.art.is_none() && self.tries < ART_TRIES {
            self.tries += 1;
            self.art = properties.Thumbnail().and_then(bytes).ok().map(Arc::new);
        }

        let controls = playback.Controls().ok();
        let can = |ask: fn(&_) -> Result<bool>| {
            controls.as_ref().and_then(|c| ask(c).ok()).unwrap_or(false)
        };
        Some(NowPlaying {
            app,
            title,
            artist,
            playing: status == Status::Playing,
            can_previous: can(|c| c.IsPreviousEnabled()),
            can_next: can(|c| c.IsNextEnabled()),
            art: self.art.clone(),
        })
    }

    pub fn send(&mut self, command: Command) {
        let Some(session) = self.session() else { return };
        let asked = match command {
            Command::PlayPause => session.TryTogglePlayPauseAsync(),
            Command::Next => session.TrySkipNextAsync(),
            Command::Previous => session.TrySkipPreviousAsync(),
        };
        if let Err(error) = asked.and_then(|answer| answer.join()) {
            crate::app::log(&format!("media: {error}"));
        }
    }
}

fn bytes(picture: IRandomAccessStreamReference) -> Result<Vec<u8>> {
    let stream = picture.OpenReadAsync()?.join()?;
    let size = stream.Size()?;
    if size == 0 || size > ART_LIMIT {
        return Err(windows::core::Error::empty());
    }
    let reader = DataReader::CreateDataReader(&stream)?;
    let loaded = reader.LoadAsync(size as u32)?.join()?;
    let mut bytes = vec![0; loaded as usize];
    reader.ReadBytes(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    use super::*;

    /// A cover is compared by which picture it is, not byte by byte.
    #[test]
    fn a_new_cover_or_state_is_a_change() {
        let now = NowPlaying {
            app: "player".into(),
            title: "song".into(),
            artist: "someone".into(),
            playing: true,
            can_previous: true,
            can_next: true,
            art: Some(Arc::new(vec![1, 2, 3])),
        };
        assert_eq!(now, now.clone());
        assert_ne!(now, NowPlaying { art: Some(Arc::new(vec![1, 2, 3])), ..now.clone() });
        assert_ne!(now, NowPlaying { art: None, ..now.clone() });
        assert_ne!(now, NowPlaying { playing: false, ..now.clone() });
        assert_ne!(now, NowPlaying { title: "next".into(), ..now.clone() });
    }

    /// Changes nothing. Run with `-- --ignored --nocapture`.
    #[test]
    #[ignore = "reads what is playing"]
    fn read_what_is_playing() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        match super::Media::default().read() {
            Some(now) => println!(
                "{} | {} | {} | playing {} | previous {} next {} | cover {:?} bytes",
                now.app,
                now.title,
                now.artist,
                now.playing,
                now.can_previous,
                now.can_next,
                now.art.map(|art| art.len()),
            ),
            None => println!("nothing is playing"),
        }
    }
}

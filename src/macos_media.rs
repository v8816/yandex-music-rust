use crate::player::{self, Job, Snapshot};
use serde_json::json;
use std::{
    ffi::{CString, c_char},
    marker::PhantomData,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::SyncSender,
    },
    time::Instant,
};

unsafe extern "C" {
    fn ymr_media_start(session: u64, callback: extern "C" fn(u64, i32, f64) -> bool);
    fn ymr_media_stop(session: u64);
    fn ymr_media_publish(
        session: u64,
        title: *const c_char,
        artist: *const c_char,
        duration: f64,
        position: f64,
        playing: bool,
    );
}

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
static CONTROLS: Mutex<Option<Controls>> = Mutex::new(None);

struct Controls {
    session: u64,
    tx: SyncSender<Job>,
    reported: Option<NowPlaying>,
}

struct NowPlaying {
    playback_id: u64,
    playing: bool,
    position: f64,
    duration: f64,
    since: Instant,
}

impl NowPlaying {
    fn matches(&self, snapshot: &Snapshot) -> bool {
        let position = if self.playing {
            (self.position + self.since.elapsed().as_secs_f64()).min(self.duration)
        } else {
            self.position
        };
        let tolerance = if self.playing { 0.75 } else { 0.01 };
        self.playback_id == snapshot.playback_id
            && self.playing == snapshot.playing
            && self.duration == snapshot.duration
            && (position - snapshot.position).abs() < tolerance
    }
}

// The app creates and drops this handle on the AppKit thread.
pub struct MediaKeys(u64, PhantomData<Rc<()>>);

pub fn start(tx: SyncSender<Job>, state: Arc<Mutex<Snapshot>>) -> Option<MediaKeys> {
    let session = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
    {
        let mut controls = CONTROLS.lock().ok()?;
        if controls.is_some() {
            return None;
        }
        *controls = Some(Controls {
            session,
            tx,
            reported: None,
        });
    }
    unsafe { ymr_media_start(session, handle_command) };
    if let Ok(snapshot) = state.lock() {
        update(&snapshot);
    }
    Some(MediaKeys(session, PhantomData))
}

impl Drop for MediaKeys {
    fn drop(&mut self) {
        if let Ok(mut controls) = CONTROLS.lock() {
            *controls = None;
        }
        unsafe { ymr_media_stop(self.0) };
    }
}

pub fn update(snapshot: &Snapshot) {
    let Ok(mut controls) = CONTROLS.lock() else {
        return;
    };
    let Some(controls) = controls.as_mut() else {
        return;
    };
    let Some(track) = snapshot.track.as_ref().filter(|_| snapshot.has_audio) else {
        if controls.reported.take().is_some() {
            unsafe {
                ymr_media_publish(
                    controls.session,
                    std::ptr::null(),
                    std::ptr::null(),
                    0.0,
                    0.0,
                    false,
                );
            }
        }
        return;
    };
    if controls
        .reported
        .as_ref()
        .is_some_and(|last| last.matches(snapshot))
    {
        return;
    }
    let title = CString::new(track.title.as_str()).unwrap_or_default();
    let artist = CString::new(track.artist()).unwrap_or_default();
    // The bridge copies both strings before scheduling the AppKit update.
    unsafe {
        ymr_media_publish(
            controls.session,
            title.as_ptr(),
            artist.as_ptr(),
            snapshot.duration,
            snapshot.position,
            snapshot.playing,
        );
    }
    controls.reported = Some(NowPlaying {
        playback_id: snapshot.playback_id,
        playing: snapshot.playing,
        position: snapshot.position,
        duration: snapshot.duration,
        since: Instant::now(),
    });
}

extern "C" fn handle_command(session: u64, command: i32, position: f64) -> bool {
    let Ok(controls) = CONTROLS.lock() else {
        return false;
    };
    let Some(controls) = controls
        .as_ref()
        .filter(|controls| controls.session == session)
    else {
        return false;
    };
    let Some(now) = &controls.reported else {
        return false;
    };
    let name = match command {
        0 => {
            if now.playing {
                "pause"
            } else {
                "play"
            }
        }
        1 => "play",
        2 => "pause",
        3 => "next",
        4 => "previous",
        5 => "seek",
        _ => return false,
    };
    let args = if name == "seek" {
        json!({"seconds": position, "playback_id": now.playback_id})
    } else {
        json!({})
    };
    player::submit(&controls.tx, name, args).is_ok()
}

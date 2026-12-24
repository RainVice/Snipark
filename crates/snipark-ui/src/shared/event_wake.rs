use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::Instant;

use gpui::{App, Keystroke, RenderImage, Window};
use snipark_domain::{KeyChord, Modifiers, normalize_key_name, unshift_key_symbol};

/// Zero-dependency async wakeup primitive used so the background controller sleeps at 0 Hz
/// when all windows are closed, while waking instantaneously on clipboard/hotkey/tray/capture events.
#[derive(Clone, Default)]
pub struct EventWake(Arc<Mutex<EventWakeState>>);

#[derive(Default)]
struct EventWakeState {
    notified: bool,
    waker: Option<Waker>,
}

impl EventWake {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn notify(&self) {
        let waker = if let Ok(mut st) = self.0.lock() {
            st.notified = true;
            st.waker.take()
        } else {
            None
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    pub fn notifier(&self) -> Arc<dyn Fn() + Send + Sync> {
        let cloned = self.clone();
        Arc::new(move || cloned.notify())
    }

    pub fn notified(&self) -> EventWakeFuture {
        EventWakeFuture(self.clone())
    }
}

pub struct EventWakeFuture(EventWake);

impl Future for EventWakeFuture {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
        if let Ok(mut st) = self.0.0.lock() {
            if st.notified {
                st.notified = false;
                return Poll::Ready(());
            }
            st.waker = Some(cx.waker().clone());
        }
        Poll::Pending
    }
}

/// Immediately drops an optional `RenderImage` from GPUI's GPU/CPU sprite atlas.
pub fn drop_render_image(
    slot: &mut Option<Arc<RenderImage>>,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    if let Some(old) = slot.take() {
        cx.drop_image(old, window);
    }
}

/// Replaces an optional `RenderImage`, immediately freeing the previous atlas tile.
pub fn replace_render_image(
    slot: &mut Option<Arc<RenderImage>>,
    next: Option<Arc<RenderImage>>,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    if let Some(old) = std::mem::replace(slot, next) {
        cx.drop_image(old, window);
    }
}

/// Converts a GPUI `Keystroke`'s modifiers into domain `Modifiers`.
pub fn keystroke_to_mods(ks: &Keystroke) -> Modifiers {
    Modifiers {
        ctrl: ks.modifiers.control,
        alt: ks.modifiers.alt,
        shift: ks.modifiers.shift,
        meta: ks.modifiers.platform,
    }
}

/// Converts a GPUI `Keystroke` into a canonical `KeyChord`, restoring `Shift` when Windows GPUI
/// collapses `Shift+digit/punctuation` into shifted symbols like `"!"` or `"~"`.
pub fn keystroke_to_chord(ks: &Keystroke) -> KeyChord {
    let mut mods = keystroke_to_mods(ks);
    let key = if let Some(base) = unshift_key_symbol(&ks.key) {
        mods.shift = true;
        base.to_string()
    } else {
        normalize_key_name(&ks.key)
    };
    KeyChord::new(mods, key)
}

#[derive(Debug, Clone)]
pub struct ToastNotice {
    pub message: String,
    pub is_error: bool,
    pub show_undo: bool,
    pub expires_at: Instant,
}

/// Shared human-readable byte-size formatter used by both clipboard previews and Settings.
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else if bytes as f64 >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Wraps top-down straight BGRA8 pixels into an `Arc<RenderImage>` for GPUI painting.
pub fn bgra_to_render_image(width: u32, height: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    let img = image::RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(img)])))
}

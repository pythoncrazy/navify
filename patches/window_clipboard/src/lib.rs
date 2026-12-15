use raw_window_handle::HasDisplayHandle;
use std::error::Error;

type Res<T> = Result<T, Box<dyn Error>>;

#[cfg(target_os = "linux")]
mod platform {
    use crate::{HasDisplayHandle, Res};
    use raw_window_handle::RawDisplayHandle::{Wayland, Xcb, Xlib};
    use std::sync::{Mutex, OnceLock};

    static X11: OnceLock<Mutex<clipboard_x11::Clipboard>> = OnceLock::new();

    pub enum Raw {
        Wayland(clipboard_wayland::Clipboard),
        X11(&'static Mutex<clipboard_x11::Clipboard>),
    }

    macro_rules! call {
        ($raw:expr, $f:ident $(, $text:expr)?) => {
            match $raw {
                Raw::Wayland(c) => c.$f($($text)?),
                Raw::X11(c) => {
                    let c = &mut *c.lock().expect("the clipboard lock");
                    c.$f($($text)?).map_err(Into::into)
                }
            }
        };
    }

    impl Raw {
        /// # Safety
        /// The display handle must be valid for the life of the clipboard.
        pub unsafe fn connect(window: &impl HasDisplayHandle) -> Res<Self> {
            Ok(match window.display_handle()?.as_raw() {
                Wayland(h) => {
                    let display = h.display.as_ptr();
                    Self::Wayland(unsafe { clipboard_wayland::Clipboard::connect(display) })
                }
                Xlib(_) | Xcb(_) => Self::X11(match X11.get() {
                    Some(c) => c,
                    None => {
                        let new = Mutex::new(clipboard_x11::Clipboard::connect()?);
                        X11.get_or_init(|| new)
                    }
                }),
                _ => Err("The window system has no clipboard.")?,
            })
        }

        pub fn read(&self) -> Res<String> {
            call!(self, read)
        }

        pub fn write(&mut self, text: String) -> Res<()> {
            call!(self, write, text)
        }

        pub fn read_primary(&self) -> Option<Res<String>> {
            Some(call!(self, read_primary))
        }

        pub fn write_primary(&mut self, text: String) -> Option<Res<()>> {
            Some(call!(self, write_primary, text))
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use crate::{HasDisplayHandle, Res};

    #[cfg(target_os = "macos")]
    pub struct Raw(clipboard_macos::Clipboard);
    #[cfg(windows)]
    pub struct Raw;

    impl Raw {
        /// # Safety
        /// The display handle must be valid for the life of the clipboard.
        pub unsafe fn connect(_: &impl HasDisplayHandle) -> Res<Self> {
            #[cfg(target_os = "macos")]
            return Ok(Self(clipboard_macos::Clipboard::new()?));
            #[cfg(windows)]
            Ok(Self)
        }

        pub fn read(&self) -> Res<String> {
            #[cfg(target_os = "macos")]
            return self.0.read();
            #[cfg(windows)]
            Ok(clipboard_win::get_clipboard_string()?)
        }

        pub fn write(&mut self, text: String) -> Res<()> {
            #[cfg(target_os = "macos")]
            return self.0.write(text);
            #[cfg(windows)]
            Ok(clipboard_win::set_clipboard_string(&text)?)
        }

        pub fn read_primary(&self) -> Option<Res<String>> {
            None
        }

        pub fn write_primary(&mut self, _: String) -> Option<Res<()>> {
            None
        }
    }
}

pub use platform::Raw as Clipboard;

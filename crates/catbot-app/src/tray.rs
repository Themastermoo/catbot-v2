//! Native system tray icon and menu (`ksni` StatusNotifierItem on Linux / KDE Plasma).
//!
//! Left-clicking the tray icon brings Catbot V2 forward. Right-clicking offers:
//! - Open Catbot V2
//! - Keep working when closed (synced with `<home_dir>/desktop-prefs.json`)
//! - Start when I log in (synced with `~/.config/autostart/catbot-v2.desktop`)
//! - Quit Catbot V2

use std::path::PathBuf;

use tao::event_loop::EventLoopProxy;

use crate::AppEvent;

#[cfg(target_os = "linux")]
mod platform {
    use std::path::PathBuf;

    use catbot_server::desktop_prefs::{DesktopPrefs, autostart};
    use ksni::blocking::{Handle, TrayMethods};
    use tao::event_loop::EventLoopProxy;

    use crate::AppEvent;

    pub struct TrayGuard {
        handle: Option<Handle<CatbotTray>>,
    }

    impl TrayGuard {
        pub fn set_waiting(&self, count: usize) {
            if let Some(handle) = &self.handle {
                let _ = handle.update(move |tray| {
                    tray.waiting = count;
                });
            }
        }

        pub fn shutdown(&mut self) {
            if let Some(handle) = self.handle.take() {
                let _ = handle.shutdown();
            }
        }
    }

    impl Drop for TrayGuard {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    struct CatbotTray {
        home_dir: PathBuf,
        icon_argb: Vec<u8>,
        keep_in_tray: bool,
        start_at_login: bool,
        waiting: usize,
        proxy: EventLoopProxy<AppEvent>,
    }

    impl CatbotTray {
        fn sync_state(&mut self) {
            self.keep_in_tray = DesktopPrefs::load(&self.home_dir).keep_in_tray;
            self.start_at_login = autostart::is_on();
        }
    }

    impl ksni::Tray for CatbotTray {
        fn id(&self) -> String {
            "catbot-v2".into()
        }

        fn title(&self) -> String {
            if self.waiting > 0 {
                format!("Catbot V2 ({} waiting)", self.waiting)
            } else {
                "Catbot V2".into()
            }
        }

        fn status(&self) -> ksni::Status {
            if self.waiting > 0 {
                ksni::Status::NeedsAttention
            } else {
                ksni::Status::Active
            }
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            vec![ksni::Icon {
                width: 64,
                height: 64,
                data: self.icon_argb.clone(),
            }]
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            let description = if self.waiting > 0 {
                format!("{} {} waiting for your reply", self.waiting, if self.waiting == 1 { "item" } else { "items" })
            } else {
                "Click to open Catbot V2".into()
            };
            ksni::ToolTip {
                title: self.title(),
                description,
                ..Default::default()
            }
        }

        fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
            let _ = self.proxy.send_event(AppEvent::ShowWindow);
        }

        fn menu_about_to_show(&mut self) {
            self.sync_state();
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::*;
            vec![
                StandardItem {
                    label: "Open Catbot V2".into(),
                    activate: Box::new(|this: &mut Self, _| {
                        let _ = this.proxy.send_event(AppEvent::ShowWindow);
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "New Catbot Window".into(),
                    activate: Box::new(|this: &mut Self, _| {
                        let _ = this.proxy.send_event(AppEvent::NewWindow { mode: None, view: None });
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "New Studio Window".into(),
                    activate: Box::new(|this: &mut Self, _| {
                        let _ = this.proxy.send_event(AppEvent::NewWindow {
                            mode: Some("studio".into()),
                            view: None,
                        });
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "Toggle Desktop Pets".into(),
                    activate: Box::new(|this: &mut Self, _| {
                        let _ = this.proxy.send_event(AppEvent::TogglePets);
                    }),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                CheckmarkItem {
                    label: "Keep working when closed".into(),
                    checked: self.keep_in_tray,
                    activate: Box::new(|this: &mut Self, _| {
                        let mut prefs = DesktopPrefs::load(&this.home_dir);
                        prefs.keep_in_tray = !prefs.keep_in_tray;
                        if prefs.save(&this.home_dir).is_ok() {
                            this.keep_in_tray = prefs.keep_in_tray;
                        }
                    }),
                    ..Default::default()
                }
                .into(),
                CheckmarkItem {
                    label: "Start when I log in".into(),
                    checked: self.start_at_login,
                    activate: Box::new(|this: &mut Self, _| {
                        let next = !autostart::is_on();
                        if let Err(err) = autostart::set(next) {
                            eprintln!("catbot-v2: could not toggle start at login: {err}");
                        }
                        this.start_at_login = autostart::is_on();
                    }),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: "Quit Catbot V2".into(),
                    activate: Box::new(|this: &mut Self, _| {
                        let _ = this.proxy.send_event(AppEvent::Quit);
                    }),
                    ..Default::default()
                }
                .into(),
            ]
        }
    }

    pub fn rgba_to_argb(rgba: &[u8]) -> Vec<u8> {
        let mut data = rgba.to_vec();
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.rotate_right(1);
        }
        data
    }

    pub fn start(
        home_dir: PathBuf,
        icon_rgba_64: &[u8],
        proxy: EventLoopProxy<AppEvent>,
    ) -> Option<TrayGuard> {
        let tray = CatbotTray {
            keep_in_tray: DesktopPrefs::load(&home_dir).keep_in_tray,
            start_at_login: autostart::is_on(),
            home_dir,
            icon_argb: rgba_to_argb(icon_rgba_64),
            waiting: 0,
            proxy,
        };
        match tray.spawn() {
            Ok(handle) => Some(TrayGuard { handle: Some(handle) }),
            Err(err) => {
                eprintln!("catbot-v2: tray icon unavailable ({err}); closing the window will quit");
                None
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use std::path::PathBuf;

    use tao::event_loop::EventLoopProxy;

    use crate::AppEvent;

    pub struct TrayGuard;

    impl TrayGuard {
        pub fn set_waiting(&self, _count: usize) {}
        pub fn shutdown(&mut self) {}
    }

    pub fn start(
        _home_dir: PathBuf,
        _icon_rgba_64: &[u8],
        _proxy: EventLoopProxy<AppEvent>,
    ) -> Option<TrayGuard> {
        None
    }
}

pub use platform::TrayGuard;

pub fn start(
    home_dir: PathBuf,
    icon_rgba_64: &[u8],
    proxy: EventLoopProxy<AppEvent>,
) -> Option<TrayGuard> {
    platform::start(home_dir, icon_rgba_64, proxy)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::platform::rgba_to_argb;

    #[test]
    fn converts_rgba_pixels_to_network_argb() {
        let argb = rgba_to_argb(&[10, 20, 30, 255, 1, 2, 3, 128]);
        assert_eq!(argb, [255, 10, 20, 30, 128, 1, 2, 3]);
    }
}

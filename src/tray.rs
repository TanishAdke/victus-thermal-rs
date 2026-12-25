use crate::config::ProfileId;
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

pub enum TrayAction {
    Open,
    SelectProfile(ProfileId),
    TogglePause,
    Exit,
}

pub struct AppTray {
    _tray: TrayIcon,
    open_id: muda::MenuId,
    silent_id: muda::MenuId,
    balanced_id: muda::MenuId,
    gaming_id: muda::MenuId,
    pause_id: muda::MenuId,
    exit_id: muda::MenuId,
}

impl AppTray {
    pub fn new() -> Result<Self, String> {
        let menu = Menu::new();
        let open_item = MenuItem::new("Open Dashboard", true, None);
        let silent_item = MenuItem::new("Profile: Silent", true, None);
        let balanced_item = MenuItem::new("Profile: Balanced", true, None);
        let gaming_item = MenuItem::new("Profile: Gaming", true, None);
        let pause_item = MenuItem::new("Pause / Resume", true, None);
        let exit_item = MenuItem::new("Exit & Restore Defaults", true, None);

        let open_id = open_item.id().clone();
        let silent_id = silent_item.id().clone();
        let balanced_id = balanced_item.id().clone();
        let gaming_id = gaming_item.id().clone();
        let pause_id = pause_item.id().clone();
        let exit_id = exit_item.id().clone();

        let _ = menu.append(&open_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&silent_item);
        let _ = menu.append(&balanced_item);
        let _ = menu.append(&gaming_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&pause_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&exit_item);

        let icon = build_badge_icon([34, 197, 94, 255])?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("HP Victus Thermal Controller")
            .with_icon(icon)
            .build()
            .map_err(|e| format!("Failed to build tray icon: {e}"))?;

        Ok(Self {
            _tray: tray,
            open_id,
            silent_id,
            balanced_id,
            gaming_id,
            pause_id,
            exit_id,
        })
    }

    pub fn update_status(&self, tooltip: &str, color_rgba: [u8; 4]) {
        let _ = self._tray.set_tooltip(Some(tooltip));
        if let Ok(icon) = build_badge_icon(color_rgba) {
            let _ = self._tray.set_icon(Some(icon));
        }
    }

    pub fn poll_actions(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == self.open_id {
                actions.push(TrayAction::Open);
            } else if ev.id == self.silent_id {
                actions.push(TrayAction::SelectProfile(ProfileId::Silent));
            } else if ev.id == self.balanced_id {
                actions.push(TrayAction::SelectProfile(ProfileId::Balanced));
            } else if ev.id == self.gaming_id {
                actions.push(TrayAction::SelectProfile(ProfileId::Gaming));
            } else if ev.id == self.pause_id {
                actions.push(TrayAction::TogglePause);
            } else if ev.id == self.exit_id {
                actions.push(TrayAction::Exit);
            }
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if matches!(ev, TrayIconEvent::DoubleClick { .. }) {
                actions.push(TrayAction::Open);
            }
        }
        actions
    }
}

/// Renders a crisp 32x32 dark circular thermal badge icon in memory.
fn build_badge_icon(accent: [u8; 4]) -> Result<Icon, String> {
    let size = 32usize;
    let mut rgba = vec![0u8; size * size * 4];
    let cx = 15.5_f32;
    let cy = 15.5_f32;

    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = (y * size + x) * 4;

            if dist <= 13.5 {
                // Dark ring border + accent core
                let px = if dist >= 10.5 {
                    [20, 24, 33, 255]
                } else {
                    accent
                };
                rgba[idx..idx + 4].copy_from_slice(&px);
            }
        }
    }

    Icon::from_rgba(rgba, size as u32, size as u32)
        .map_err(|e| format!("Failed to build RGBA icon: {e}"))
}

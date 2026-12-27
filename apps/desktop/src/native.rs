use super::{PhysicalPosition, PhysicalSize, SavedWindowState, State, Window, WindowTracker};
use tauri::Manager;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};

#[tauri::command]
pub fn tray_language(tracker: State<'_, WindowTracker>, russian: bool) {
    *tracker.tray_language.lock().unwrap() = Some(russian);
}

const RU: (&str, &str, &str) = ("CodeAtlas свёрнут в трей. Наблюдение за включёнными проектами продолжается. Открой CodeAtlas через значок в трее или запусти снова. Для полного выхода выбери Quit CodeAtlas в меню значка или «Выйти» в приложении.", "Больше не показывать", "Напомнить при следующем запуске");
const EN: (&str, &str, &str) = ("CodeAtlas is in the system tray. Watching continues for enabled projects. Use the tray icon or launch CodeAtlas again to reopen. To stop watching and exit, choose Quit CodeAtlas in the tray menu or Quit in the app.", "Don't show again", "Remind me next session");

impl WindowTracker {
    pub fn prepare_tray(&self, window: &Window) {
        self.capture_window(window);
        self.flush();
        if self.state.lock().unwrap().skip_tray_hint {
            return;
        }
        // Take the preference once per session, even if the user dismisses the dialog.
        let Some(russian) = self.tray_language.lock().unwrap().take() else {
            return;
        };
        let (hint, hide, later) = if russian { RU } else { EN };
        // The async dialog must stay independent of the window about to be hidden.
        let app = window.app_handle().clone();
        window
            .dialog()
            .message(hint)
            .title("CodeAtlas")
            .buttons(MessageDialogButtons::OkCancelCustom(
                hide.into(),
                later.into(),
            ))
            .show(move |remember| {
                if remember {
                    let tracker = app.state::<WindowTracker>();
                    tracker.state.lock().unwrap().skip_tray_hint = true;
                    tracker.flush();
                }
            });
    }
}

type Point = PhysicalPosition<i32>;
type Size = PhysicalSize<u32>;

pub fn on_screen(s: &SavedWindowState, origin: Point, size: Size) -> bool {
    (0..i64::from(size.width)).contains(&(i64::from(s.x) + 120 - i64::from(origin.x)))
        && (0..i64::from(size.height)).contains(&(i64::from(s.y) + 30 - i64::from(origin.y)))
}

pub fn placement(s: &SavedWindowState, keep: bool, origin: Point, area: Size) -> (Size, Point) {
    let size = Size::new(
        s.width.max(750).min(area.width),
        s.height.max(540).min(area.height),
    );
    let axis = |old: i32, start: i32, room: u32| {
        let free = room.min(i32::MAX as u32) as i32;
        if keep {
            old.clamp(start, start.saturating_add(free))
        } else {
            start.saturating_add(free / 2)
        }
    };
    let pos = Point::new(
        axis(s.x, origin.x, area.width - size.width),
        axis(s.y, origin.y, area.height - size.height),
    );
    (size, pos)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disconnected_display_recenters_and_limits_size() {
        let s = SavedWindowState {
            x: -2100,
            y: 80,
            width: 1900,
            height: 650,
            ..Default::default()
        };
        let origin = Point::new(0, 0);
        let size = Size::new(1280, 730);
        assert!(!on_screen(&s, origin, size));
        assert_eq!(
            placement(&s, false, origin, size),
            (Size::new(1280, 650), Point::new(0, 40))
        );
        let left = Point::new(-2200, 0);
        assert!(on_screen(&s, left, size));
        assert_eq!(placement(&s, true, left, size).1, Point::new(-2200, 80));
    }
}

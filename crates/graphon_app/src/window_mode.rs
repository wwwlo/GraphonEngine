//! Режимы окна: оконный / без рамки / полный экран (borderless) /
//! эксклюзивный полный экран (смена видеорежима монитора). Общий код
//! редактора и плеера: атрибуты при старте, рантайм-переключение (Alt+Enter,
//! окно «Настройки»), хранение выбора (editor_settings.yaml / player.cfg).
//!
//! Surface пересоздавать не нужно: `set_fullscreen`/`set_decorations`
//! шлют `Resized`/`ScaleFactorChanged`, существующий путь
//! `Job::Resize → Gfx::resize` переконфигурирует свопчейн. Все мутации
//! окна — с главного потока (владелец `App.window`).

use winit::dpi::PhysicalSize;
use winit::monitor::{MonitorHandle, VideoModeHandle};
use winit::window::{Fullscreen, Window};

/// Режим окна приложения.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum WindowMode {
    /// Обычное окно с рамкой (у редактора — кастомный кэпшен, если
    /// `WindowPrefs.native_frame` выключен).
    #[default]
    Windowed,
    /// Окно без рамки на рабочем столе (декорации сняты, размер свой).
    Borderless,
    /// Полный экран поверх рабочего стола (borderless fullscreen).
    Fullscreen,
    /// Эксклюзивный полный экран: монитор переключается в выбранный
    /// видеорежим (`video_mode`).
    Exclusive,
}

impl WindowMode {
    /// Подписи для ComboBox'ов настроек (редактор и «Плеер» в «Проекте»).
    pub fn label(self) -> &'static str {
        match self {
            WindowMode::Windowed => "Окно",
            WindowMode::Borderless => "Окно без рамки",
            WindowMode::Fullscreen => "Полный экран",
            WindowMode::Exclusive => "Полный экран (эксклюзивный)",
        }
    }

    /// Все режимы в порядке подписей.
    pub const ALL: [WindowMode; 4] = [
        WindowMode::Windowed,
        WindowMode::Borderless,
        WindowMode::Fullscreen,
        WindowMode::Exclusive,
    ];
}

/// Сохраняемый выбор видеорежима для [`WindowMode::Exclusive`]:
/// совпадение по разрешению, максимум частоты. `refresh_mhz` — миллигерцы
/// (как у `VideoModeHandle::refresh_rate_millihertz`). `None` в настройках
/// = нативное разрешение максимальной частоты.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct VideoModeSel {
    pub width: u32,
    pub height: u32,
    pub refresh_mhz: u32,
}

/// Минимальный доступ к видеорежиму: реальная обработка — в
/// `pick_video_mode_impl`, тесты гоняют её на кортежах.
trait ModeLike {
    fn size(&self) -> PhysicalSize<u32>;
    fn refresh_mhz(&self) -> u32;
}

impl ModeLike for VideoModeHandle {
    fn size(&self) -> PhysicalSize<u32> {
        self.size()
    }
    fn refresh_mhz(&self) -> u32 {
        self.refresh_rate_millihertz()
    }
}

impl ModeLike for (PhysicalSize<u32>, u32) {
    fn size(&self) -> PhysicalSize<u32> {
        self.0
    }
    fn refresh_mhz(&self) -> u32 {
        self.1
    }
}

fn pick_video_mode_impl<M: ModeLike>(
    modes: impl IntoIterator<Item = M>,
    sel: Option<VideoModeSel>,
) -> Option<M> {
    let mut best: Option<M> = None;
    for m in modes {
        if let Some(sel) = sel {
            let s = m.size();
            if s.width != sel.width || s.height != sel.height {
                continue;
            }
        }
        let better = match &best {
            None => true,
            Some(b) => {
                let (bs, ms) = (b.size(), m.size());
                (ms.width * ms.height, m.refresh_mhz()) > (bs.width * bs.height, b.refresh_mhz())
            }
        };
        if better {
            best = Some(m);
        }
    }
    best
}

/// Выбор видеорежима из списка монитора. `sel=None` — максимальное
/// разрешение при максимальной частоте; иначе — точное совпадение
/// разрешения, из совпавших максимальная частота.
pub fn pick_video_mode(
    modes: impl IntoIterator<Item = VideoModeHandle>,
    sel: Option<VideoModeSel>,
) -> Option<VideoModeHandle> {
    pick_video_mode_impl(modes, sel)
}

/// Тоггл для Alt+Enter: оконные режимы → полный экран (borderless),
/// полный экран — обратно в окно.
pub fn toggled(current: WindowMode) -> WindowMode {
    match current {
        WindowMode::Windowed | WindowMode::Borderless => WindowMode::Fullscreen,
        WindowMode::Fullscreen | WindowMode::Exclusive => WindowMode::Windowed,
    }
}

/// Применить режим к живому окну (главный поток). `decorated_windowed` —
/// желаемые декорации оконного режима: у плеера всегда true, у редактора —
/// `WindowPrefs.native_frame`. `saved_size` — размер окна до входа в
/// полный экран (восстанавливается при возврате в оконный режим).
///
/// Эксклюзивный режим может тихо не встать (нет видеорежима) — тогда
/// WARN и откат на borderless fullscreen. Возвращает фактически
/// установленный режим.
pub fn apply_window_mode(
    window: &Window,
    mode: WindowMode,
    sel: Option<VideoModeSel>,
    decorated_windowed: bool,
    saved_size: Option<PhysicalSize<u32>>,
) -> WindowMode {
    // Z-order: winit при входе в fullscreen шлёт SetWindowPos со
    // SWP_NOZORDER — окно остаётся там, где стояло. Из развёрнутого
    // окна это «под панелью задач»: панель остаётся поверх fullscreen и
    // не перерисовывается (чёрная полоса). Поднимаем окно над панелью
    // на время fullscreen и возвращаем обычный порядок при выходе.
    match mode {
        WindowMode::Fullscreen | WindowMode::Exclusive => {
            window.set_window_level(winit::window::WindowLevel::AlwaysOnTop);
        }
        WindowMode::Windowed | WindowMode::Borderless => {
            window.set_window_level(winit::window::WindowLevel::Normal);
        }
    }
    match mode {
        WindowMode::Fullscreen => {
            window.set_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        WindowMode::Exclusive => {
            let monitor: Option<MonitorHandle> = window.current_monitor();
            let picked = monitor
                .map(|m| pick_video_mode(m.video_modes(), sel))
                .flatten();
            match picked {
                Some(vm) => window.set_fullscreen(Some(Fullscreen::Exclusive(vm))),
                None => {
                    log::warn!(
                        "эксклюзивный режим: видеорежим {:?} не найден — borderless",
                        sel
                    );
                    window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                    window.request_redraw();
                    return WindowMode::Fullscreen;
                }
            }
        }
        WindowMode::Borderless => {
            window.set_fullscreen(None);
            window.set_decorations(false);
            #[cfg(target_os = "windows")]
            {
                use winit::platform::windows::WindowExtWindows as _;
                window.set_undecorated_shadow(true);
            }
            if let Some(s) = saved_size {
                let _ = window.request_inner_size(s);
            }
        }
        WindowMode::Windowed => {
            window.set_fullscreen(None);
            window.set_decorations(decorated_windowed);
            if let Some(s) = saved_size {
                let _ = window.request_inner_size(s);
            }
        }
    }
    window.request_redraw();
    mode
}

/// Список видеорежимов монитора окна для UI: дедуп по «WxH@Гц»,
/// сортировка по убыванию разрешения и частоты. Пусто — без живого
/// окна/монитора.
pub fn monitor_video_modes(window: &Window) -> Vec<VideoModeSel> {
    let mut v: Vec<VideoModeSel> = window
        .current_monitor()
        .into_iter()
        .flat_map(|m| m.video_modes())
        .map(|m| {
            let s = m.size();
            VideoModeSel {
                width: s.width,
                height: s.height,
                refresh_mhz: m.refresh_rate_millihertz(),
            }
        })
        .collect();
    v.sort_by(|a, b| (b.width * b.height, b.refresh_mhz).cmp(&(a.width * a.height, a.refresh_mhz)));
    v.dedup();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sel(width: u32, height: u32, refresh_mhz: u32) -> Option<VideoModeSel> {
        Some(VideoModeSel {
            width,
            height,
            refresh_mhz,
        })
    }

    fn modes() -> Vec<(PhysicalSize<u32>, u32)> {
        vec![
            (PhysicalSize::new(1920, 1080), 60_000),
            (PhysicalSize::new(2560, 1440), 60_000),
            (PhysicalSize::new(1920, 1080), 144_000),
        ]
    }

    #[test]
    fn pick_no_sel_takes_max_resolution_then_refresh() {
        let m = pick_video_mode_impl(modes(), None).unwrap();
        assert_eq!(m.size(), PhysicalSize::new(2560, 1440));
    }

    #[test]
    fn pick_sel_filters_resolution_max_refresh() {
        let m = pick_video_mode_impl(modes(), sel(1920, 1080, 60_000)).unwrap();
        assert_eq!(m, (PhysicalSize::new(1920, 1080), 144_000));
        assert!(pick_video_mode_impl(modes(), sel(1600, 900, 60_000)).is_none());
    }

    #[test]
    fn toggled_roundtrip() {
        assert_eq!(toggled(WindowMode::Windowed), WindowMode::Fullscreen);
        assert_eq!(toggled(WindowMode::Borderless), WindowMode::Fullscreen);
        assert_eq!(toggled(WindowMode::Fullscreen), WindowMode::Windowed);
        assert_eq!(toggled(WindowMode::Exclusive), WindowMode::Windowed);
        // Обратно из Fullscreen — всегда в оконный режим, не в исходный.
        assert_eq!(
            toggled(toggled(WindowMode::Borderless)),
            WindowMode::Windowed,
        );
    }

    #[test]
    fn mode_serde_snake_case_roundtrip() {
        for m in WindowMode::ALL {
            let s = serde_yaml_ng::to_string(&m).unwrap();
            let back: WindowMode = serde_yaml_ng::from_str(&s).unwrap();
            assert_eq!(back, m);
        }
        let v: WindowMode = serde_yaml_ng::from_str("exclusive\n").unwrap();
        assert_eq!(v, WindowMode::Exclusive);
    }
}

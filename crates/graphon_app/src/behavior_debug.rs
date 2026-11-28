//! Отладчик behavior-графов: точки остановки, watch-окно, стек вызовов.
//!
//! Определения (точки/watch) живут в сессии редактора и НЕ переживают
//! перезапуск — как и журнал трассировки. На тик мир прокидывает ссылку на
//! определения в ядро через [`BgFrame::debug`]; срабатывание точки остановки
//! сохраняется в [`BgRuntime::suspend`] (ядро), мир при чтении строит
//! закладку [`BgHalt`] и ставит паузу. Watch-окно читает снимок переменных
//! из [`BgInstanceSnapshot`] (мир заполняет его на кадр из живого рантайма).

use crate::behavior_graph::{BgBreakpoint, BgHalt, BgStackFrame, BgValue, BgWatchEntry};

/// Сессионное состояние отладчика behavior-графов (в EditorSession).
#[derive(Default)]
pub struct BgDebugState {
    /// Точки остановки по графам: uid .geb → список. Панель ставит/снимает
    /// их из контекстного меню ноды; мир применяет к инстансам на тик.
    pub breakpoints: std::collections::HashMap<u64, Vec<BgBreakpoint>>,
    /// Watch-записи по графам: uid .geb → имена переменных.
    pub watches: std::collections::HashMap<u64, Vec<BgWatchEntry>>,
    /// Активная закладка остановки (сработавшая точка). Одна — последняя
    /// сработавшая; снимается кнопкой «Продолжить»/«Перешагнуть».
    pub halt: Option<BgHalt>,
}

impl BgDebugState {
    /// Есть ли работа для ядерного отладчика на этом графе.
    pub fn has_breakpoints(&self, uid: u64) -> bool {
        self.breakpoints
            .get(&uid)
            .is_some_and(|list| !list.is_empty())
    }

    /// Точки остановки графа (пусто — нет/нет ключа).
    pub fn breakpoints_of(&self, uid: u64) -> Vec<BgBreakpoint> {
        self.breakpoints.get(&uid).cloned().unwrap_or_default()
    }

    /// Watch-записи графа.
    pub fn watches_of(&self, uid: u64) -> Vec<BgWatchEntry> {
        self.watches.get(&uid).cloned().unwrap_or_default()
    }

    /// Переключить точку остановки на ноде графа. Возвращает новое состояние
    /// (true — точка стоит).
    pub fn toggle_breakpoint(&mut self, uid: u64, node: u64) -> bool {
        let list = self.breakpoints.entry(uid).or_default();
        if let Some(i) = list.iter().position(|b| b.node == node) {
            list.remove(i);
            if list.is_empty() {
                self.breakpoints.remove(&uid);
            }
            false
        } else {
            list.push(BgBreakpoint {
                node,
                var: String::new(),
                value: BgValue::F32(0.0),
            });
            true
        }
    }

    /// Условие точки остановки: переменная + значение (пусто var — снять
    /// условие, точка становится безусловной).
    pub fn set_breakpoint_condition(&mut self, uid: u64, node: u64, var: &str, value: BgValue) {
        let list = self.breakpoints.entry(uid).or_default();
        if let Some(b) = list.iter_mut().find(|b| b.node == node) {
            b.var = var.to_string();
            b.value = value;
        }
    }

    /// Добавить watch-запись (имя переменной; дубли отсекаются).
    pub fn add_watch(&mut self, uid: u64, name: &str) {
        if name.is_empty() {
            return;
        }
        let list = self.watches.entry(uid).or_default();
        if list.iter().any(|w| w.name == name) {
            return;
        }
        list.push(BgWatchEntry {
            name: name.to_string(),
        });
    }

    /// Убрать watch-запись по индексу.
    pub fn remove_watch(&mut self, uid: u64, idx: usize) {
        let Some(list) = self.watches.get_mut(&uid) else {
            return;
        };
        if idx < list.len() {
            list.remove(idx);
        }
        if list.is_empty() {
            self.watches.remove(&uid);
        }
    }

    /// Закладка остановки: построить из сработавшей точки + снимков.
    pub fn set_halt(
        &mut self,
        graph_uid: Option<u64>,
        rel: String,
        name: String,
        breakpoint: BgBreakpoint,
        vars: Vec<(String, BgValue)>,
        stack: Vec<BgStackFrame>,
    ) {
        self.halt = Some(BgHalt {
            graph_uid,
            rel,
            name,
            breakpoint,
            vars,
            stack,
        });
    }

    /// Команда «Продолжить»: закладка снимается, режим — Continue.
    pub fn resume_continue(&mut self) {
        self.halt = None;
    }

    /// Команда «Перешагнуть»: закладка снимается; сработавшая точка уже
    /// подавлена ядром на следующий обычный тик (BgRuntime::skip_node).
    pub fn resume_step_over(&mut self) {
        self.halt = None;
    }
}

#[cfg(test)]
mod tests {
    use super::BgDebugState;

    #[test]
    fn debugger_gate_follows_breakpoints_not_watches() {
        let mut state = BgDebugState::default();
        state.add_watch(7, "hp");
        assert!(!state.has_breakpoints(7));
        assert!(state.toggle_breakpoint(7, 3));
        assert!(state.has_breakpoints(7));
        assert!(!state.toggle_breakpoint(7, 3));
        assert!(!state.has_breakpoints(7));
    }
}

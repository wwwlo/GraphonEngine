//! Scene calendar API. UTC microseconds are strings on the graph boundary:
//! conversion to f32 would discard minutes at modern epochs.
use crate::{
    data_in, data_out, BgEvent, BgFrame, BgNode, BgNodeAccess, BgNodeCategory, BgNodeDef, BgPort,
    BgRuntime, BgSchedule, BgType, BgValue, EvalCx, ExecCx, EXEC_IN, EXEC_NEXT,
};
use std::sync::Arc;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CalendarReading {
    pub utc_micros: i64,
    pub local_date: String,
    pub local_hours: f32,
    pub speed: f32,
    /// None means seasonal profiles are disabled (e.g. at the equator).
    pub season: Option<&'static str>,
    pub season_fraction: f32,
}

pub const SUNRISE: &str = "sunrise";
pub const SUNSET: &str = "sunset";
pub const SEASON_CHANGED: &str = "season-changed";

struct CalendarEvent(&'static str, &'static str, &'static str);

impl BgNodeDef for CalendarEvent {
    fn kind_id(&self) -> &str {
        self.0
    }
    fn title(&self) -> &'static str {
        self.2
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn update_schedule(&self) -> Option<BgSchedule> {
        Some(BgSchedule::Frame)
    }
    fn is_event(&self) -> bool {
        true
    }
    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }
    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[
            EXEC_NEXT,
            data_out("UTC, мкс", BgType::Str),
            data_out("местная дата", BgType::Str),
            data_out("местный час", BgType::F32),
            data_out("сезон", BgType::Str),
        ];
        OUT
    }
    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &BgFrame,
        self_id: u64,
        rt: &mut BgRuntime,
    ) -> bool {
        // User events share the same namespace. A name alone is not a calendar crossing.
        if let Some(ev) = frame.events.iter().find(|ev| {
            ev.name == self.1
                && (ev.target == 0 || ev.target == self_id)
                && !ev.str_of("local_date").is_empty()
                && ev.str_of("utc_micros").parse::<i64>().is_ok()
        }) {
            rt.payload_set(node.id, ev.clone());
            true
        } else {
            false
        }
    }
    fn eval_out(&self, _: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let ev = cx.payload::<BgEvent>();
        match port {
            1 | 2 | 4 => {
                let key = match port {
                    1 => "utc_micros",
                    2 => "local_date",
                    _ => "season",
                };
                Some(BgValue::Str(ev.map_or("", |v| v.str_of(key)).to_owned()))
            }
            3 => Some(BgValue::F32(ev.map_or(0.0, |v| v.f32_of("hours")))),
            _ => None,
        }
    }
}
struct ReadCalendar;
impl BgNodeDef for ReadCalendar {
    fn kind_id(&self) -> &str {
        "get-time-of-day"
    }
    fn title(&self) -> &'static str {
        "Время суток и сезон"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }
    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[
            data_out("местный час", BgType::F32),
            data_out("местная дата", BgType::Str),
            data_out("UTC, мкс", BgType::Str),
            data_out("скорость", BgType::F32),
            data_out("сезон", BgType::Str),
            data_out("доля сезона", BgType::F32),
        ];
        OUT
    }
    fn eval_out(&self, _: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let r = cx.host.local_calendar().unwrap_or_default();
        Some(match port {
            0 => BgValue::F32(r.local_hours),
            1 => BgValue::Str(r.local_date),
            2 => BgValue::Str(r.utc_micros.to_string()),
            3 => BgValue::F32(r.speed),
            4 => BgValue::Str(r.season.unwrap_or("").to_owned()),
            5 => BgValue::F32(r.season_fraction),
            _ => return None,
        })
    }
}
enum SetCalendar {
    Hours,
    Speed,
}
impl BgNodeDef for SetCalendar {
    fn kind_id(&self) -> &str {
        match self {
            Self::Hours => "set-time-of-day",
            Self::Speed => "set-time-speed",
        }
    }
    fn title(&self) -> &'static str {
        match self {
            Self::Hours => "Задать время суток",
            Self::Speed => "Задать скорость часов",
        }
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        const HOURS: &[BgPort] = &[EXEC_IN, data_in("местный час", BgValue::F32(12.0))];
        const SPEED: &[BgPort] = &[EXEC_IN, data_in("игр. с/с", BgValue::F32(1.0))];
        match self {
            Self::Hours => HOURS,
            Self::Speed => SPEED,
        }
    }
    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[EXEC_NEXT, data_out("принято", BgType::Bool)];
        OUT
    }
    fn exec(&self, _: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_f32(1);
        let ok = match self {
            Self::Hours => cx.host.set_local_hours(value),
            Self::Speed => cx.host.set_calendar_speed(value),
        };
        cx.set_payload(ok);
        cx.next();
    }
    fn eval_out(&self, _: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        (port == 1).then(|| BgValue::Bool(cx.payload::<bool>().copied().unwrap_or(false)))
    }
}
pub fn definitions() -> Vec<Arc<dyn BgNodeDef>> {
    vec![
        Arc::new(CalendarEvent("on-sunrise", SUNRISE, "Восход")),
        Arc::new(CalendarEvent("on-sunset", SUNSET, "Закат")),
        Arc::new(CalendarEvent(
            "on-season-changed",
            SEASON_CHANGED,
            "Смена сезона",
        )),
        Arc::new(ReadCalendar),
        Arc::new(SetCalendar::Hours),
        Arc::new(SetCalendar::Speed),
    ]
}

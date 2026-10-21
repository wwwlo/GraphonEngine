//! HUD игрового режима (этап 45): прицел, полоса здоровья игрока и
//! счётчик убийств поверх рендера. egui-слой без хит-теста — ввод игры
//! (залоченная мышь) не задевает; данные читает из мира на каждый кадр.

use egui::{pos2, Color32, Context, Stroke};

const TEXT: Color32 = Color32::from_rgb(235, 235, 235);
/// Красный при пустом здоровье (порог — на полосе).
const HP_LOW: Color32 = Color32::from_rgb(200, 60, 50);
const HP_OK: Color32 = Color32::from_rgb(120, 200, 90);

/// Нарисовать HUD Play (вызывается из кадра редактора, когда мир в Play).
pub fn draw(ctx: &Context, world: &World) {
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let panel = Color32::from_rgba_premultiplied(12, 14, 18, 150);
    let accent = Color32::from_rgba_premultiplied(255, 255, 255, 220);
    egui::Area::new(egui::Id::new("play_hud"))
        .fixed_pos(screen.min)
        .interactable(false)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let p = ui.painter_at(screen);
            let c = screen.center();
            // Прицел — крест с разрывом в центре (классика хитскана).
            let (len, gap) = (9.0, 4.0);
            let stroke = Stroke::new(1.5, accent);
            p.line_segment([pos2(c.x - gap - len, c.y), pos2(c.x - gap, c.y)], stroke);
            p.line_segment([pos2(c.x + gap, c.y), pos2(c.x + gap + len, c.y)], stroke);
            p.line_segment([pos2(c.x, c.y - gap - len), pos2(c.x, c.y - gap)], stroke);
            p.line_segment([pos2(c.x, c.y + gap), pos2(c.x, c.y + gap + len)], stroke);
            p.circle_filled(c, 1.2, accent);

            // Здоровье игрока (тег «player» + авторский health): полоса
            // внизу слева. Без игрока в сцене — не рисуется.
            if let Some((hp, max)) = world.player_health() {
                let frac = if max > 0.0 {
                    (hp / max).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (w, h) = (220.0, 14.0);
                let rect = egui::Rect::from_min_size(
                    pos2(screen.left() + 16.0, screen.bottom() - h - 16.0),
                    egui::vec2(w, h),
                );
                p.rect_filled(rect.expand(4.0), 4.0, panel);
                p.rect_filled(
                    rect,
                    3.0,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 40),
                );
                if frac > 0.0 {
                    let fill =
                        egui::Rect::from_min_max(rect.min, pos2(rect.min.x + w * frac, rect.max.y));
                    p.rect_filled(fill, 3.0, if frac < 0.3 { HP_LOW } else { HP_OK });
                }
                p.text(
                    pos2(rect.min.x, rect.min.y - 14.0),
                    egui::Align2::LEFT_TOP,
                    format!("HP {:.0} / {:.0}", hp, max),
                    egui::FontId::proportional(13.0),
                    TEXT,
                );
            }

            // Счётчик убийств — сверху по центру, только когда есть что
            // показывать (мир без стрельбы не захламляется).
            if world.play_kills > 0 {
                p.text(
                    pos2(c.x, screen.top() + 8.0),
                    egui::Align2::CENTER_TOP,
                    format!("Убито: {}", world.play_kills),
                    egui::FontId::proportional(15.0),
                    TEXT,
                );
            }

            // Смерть игрока (этап 47): затемнение + подсказка рестарта
            // поверх остальных элементов (HP-полоса и так на нуле).
            if world.player_dead() {
                p.rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(60, 8, 8, 150));
                p.text(
                    pos2(c.x, c.y - 24.0),
                    egui::Align2::CENTER_CENTER,
                    "ВЫ ПОГИБЛИ",
                    egui::FontId::proportional(42.0),
                    HP_LOW,
                );
                p.text(
                    pos2(c.x, c.y + 24.0),
                    egui::Align2::CENTER_CENTER,
                    "Enter — заново",
                    egui::FontId::proportional(16.0),
                    TEXT,
                );
            }

            // Патроны (этап 46): внизу справа — «магазин / запас». Пишет
            // нода Weapon сущности с тегом «player»; без оружия — пусто.
            if let Some((mag, reserve)) = world.play_ammo_display {
                p.text(
                    pos2(screen.right() - 16.0, screen.bottom() - 40.0),
                    egui::Align2::RIGHT_BOTTOM,
                    format!("{} / {}", mag, reserve),
                    egui::FontId::proportional(22.0),
                    if mag <= 0.0 { HP_LOW } else { TEXT },
                );
                if mag <= 0.0 {
                    p.text(
                        pos2(screen.right() - 16.0, screen.bottom() - 64.0),
                        egui::Align2::RIGHT_BOTTOM,
                        "R — перезарядить",
                        egui::FontId::proportional(13.0),
                        TEXT,
                    );
                }
            }
        });
}

use crate::world::World;

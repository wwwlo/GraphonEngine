//! Ассет кривой/градиента `.gecv`: формат + дефолтные содержимого.
//!
//! Один ассет — одно значение: либо [`MinMaxCurve`] (все 4 режима:
//! константа/пара/кривая/две кривые), либо [`ColorGradient`]. Вид значения
//! — тег `kind` (`curve` | `gradient`). Панель частиц ссылается на ассет
//! `GesRef`-ом — см. `ScalarParam`/`GradientParam` в `particles.rs`.
//!
//! Формат нативный, как у `.ges`/`.gsg`/`.geb`: файл и есть рантайм,
//! runtime-конверсия (типа `.gtex`) не нужна. Каноническая запись —
//! `to_gecv_string`, круговой тест внизу.

use serde::{Deserialize, Serialize};

use crate::particles::{ColorGradient, CurveKey, MinMaxCurve};

/// Ассет `.gecv`: кривая или градиент (тег `kind`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum CurveAsset {
    Curve {
        curve: MinMaxCurve,
    },
    Gradient {
        gradient: ColorGradient,
    },
}

impl CurveAsset {
    /// Каноническая запись .gecv (byte-stable диффы в git, как у .ges/.gsg).
    pub fn to_gecv_string(&self) -> Result<String, serde_yaml_ng::Error> {
        serde_yaml_ng::to_string(self)
    }

    pub fn from_gecv_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        serde_yaml_ng::from_str(s)
    }

    /// «Создать кривую» в браузере: затухание 1 → 0.2 — нейтральная
    /// отправная точка (размер/альфа по времени жизни).
    pub fn default_curve() -> Self {
        Self::Curve {
            curve: MinMaxCurve::Curve {
                keys: vec![CurveKey(0.0, 1.0), CurveKey(1.0, 0.2)],
            },
        }
    }

    /// «Создать градиент»: белый непрозрачный → белый прозрачный (дым).
    pub fn default_gradient() -> Self {
        Self::Gradient {
            gradient: ColorGradient {
                keys: vec![
                    crate::particles::GradientKey {
                        t: 0.0,
                        color: [1.0; 4],
                    },
                    crate::particles::GradientKey {
                        t: 1.0,
                        color: [1.0, 1.0, 1.0, 0.0],
                    },
                ],
            },
        }
    }

    pub fn is_curve(&self) -> bool {
        matches!(self, Self::Curve { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gecv_round_trip_curve() {
        let a = CurveAsset::default_curve();
        let s = a.to_gecv_string().unwrap();
        let b = CurveAsset::from_gecv_str(&s).unwrap();
        assert_eq!(a, b);
        assert!(s.starts_with("kind: curve"));
    }

    #[test]
    fn gecv_round_trip_gradient() {
        let a = CurveAsset::default_gradient();
        let s = a.to_gecv_string().unwrap();
        let b = CurveAsset::from_gecv_str(&s).unwrap();
        assert_eq!(a, b);
        assert!(s.starts_with("kind: gradient"));
    }

    #[test]
    fn gecv_between_curves_payload_round_trip() {
        // Режим «между двумя кривыми» живёт только внутри ассета.
        let a = CurveAsset::Curve {
            curve: MinMaxCurve::BetweenCurves {
                a: vec![CurveKey(0.0, 0.0), CurveKey(1.0, 1.0)],
                b: vec![CurveKey(0.0, 1.0), CurveKey(1.0, 0.0)],
            },
        };
        let s = a.to_gecv_string().unwrap();
        let b = CurveAsset::from_gecv_str(&s).unwrap();
        assert_eq!(a, b);
    }
}

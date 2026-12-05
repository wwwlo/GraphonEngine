---
name: vegetation-test-scenes
description: Внешние сцены и паки для тестирования растительности — San Miguel,
  Poly Haven/Quaternius, Bistro-зеркала и их лицензии
metadata:
  node_type: memory
  type: reference
  originSessionId: sess_482edf65-afce-4406-9bbc-9fd27193431d
---

# Тестовые сцены с растительностью (исследование 2026-12-04)

Готовых «лесных» тестовых сцен в glTF почти нет: индустрия тестирует большой конвертируемой сценой + CC0-паками моделей, либо фирменными сэмплами UE/Unity/Unigine как эталоном.

## Большая готовая сцена
- **San Miguel** — двор отеля в Сан-Мигель-де-Альенде, плотная растительность, ~2.8M tris; OBJ+MTL+текстуры на `casual-effects.com/data` (McGuire Graphics Archive), автор Guillermo M. Leal Llaguno, «used with permission» (не CC, для рендер-исследований); pbrt-версия — `github.com/mmp/pbrt-v4-scenes`, папка `sanmiguel/`. В GE: OBJ → glTF → gem-конвейер.

## CC0-паки моделей в glTF
- **Poly Haven** `polyhaven.com/models/nature/trees` — 13 деревьев/саженцев (Fir/Pine/Island/Jacaranda/Quiver), часть с готовыми LOD, текстуры до 8K, glTF, CC0. Namaqualand library — 30+ сканов пустынных растений в glTF/USD.
- **Quaternius** (`quaternius.com`, зеркала itch.io/OpenGameArt) — Ultimate Nature Pack: деревья, трава, кусты, пни, грибы; CC0, GLB. Низкополигональный — под массовый инстансинг/кулл.
- **Kenney Nature Kit** (`kenney.nl`) — CC0, GLB/OBJ/FBX.

## Megascans / Fab
- `fab.com` (экс-Quixel): 22 бесплатных скан-дерева и лесные паки, но лицензия «бесплатно» привязана к использованию в UE/Fortnite; для стороннего движка нужна платная подписка.

## Amazon Lumberyard Bistro
- Оригинал мёртв: `github.com/AmazonLumberyard/Bistro` → 404, `github.com/aws/lumberyard` архивирован, «no longer offered». Исходник — архивный `nginetechnologies/sample-bistro.nproject` (2017 GDC-демо **anti-aliasing и transparency**; сцена изначально строилась как showcase прозрачности).
- Живые зеркала: `neftaly/bistro-gltf` (Bistro v5.2; `variants/hq/Bistro.gltf` ~600 МБ, meshopt + UASTC KTX2; `variants/web/Bistro.gltf` ~75 МБ, Draco + AVIF; лицензия «Bistro is © Amazon and CC BY 4.0» — атрибуция обязательна); `FlaxEngine/Bistro` (лицензия в README не указана); `keijiro/BistroUnity`; `2Retr0/GodotLumberyardBistro` (MIT на код репо, cleaned .glb, текстуры даунсемплены, ~50–60 fps на Arc iGPU 4 Xe в 1080p).
- **Ловушка для GE:** оба варианта `bistro-gltf` сжаты (Draco/EXT_meshopt) и используют KTX2/UASTC или AVIF. Поддержка этих расширений glTF-импортёром GE **не проверялась** — проверить до скачивания 600 МБ, иначе брать Godot/Flax-порт или конвертировать через Blender.
- Растительность в сцене есть (деревья в кадках, растения в интерьере), но главная ценность — alpha-cutout карточки в плотной ночной геометрии: сечения cutout, тени на листве, TAA/SSR, draw-call/LOD.

## Как сопоставить с задачами GE
- Cutout-листва/SSS/тени крупным планом → Poly Haven деревья.
- Массовый инстансинг/кулл травы → Quaternius.
- Интеграционный стресс всего конвейера → San Miguel (как Sponza, но с растительностью).
- Alpha/AA/прозрачность в плотной сцене → Bistro.

Связано: [[scatter-grass-topic]], [[import-formats-topic]], [[references-topic]].

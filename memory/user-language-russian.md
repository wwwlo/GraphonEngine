---
name: user-language-russian
description: User communicates in Russian
metadata:
  node_type: memory
  type: user
  originSessionId: sess_a4fcf50f-328d-4d8d-95ff-dd170cc2967a
---

The user writes in Russian (with occasional typos, e.g. «комерческих»). Respond in Russian.

The user also works in a Russian keyboard layout (ЙЦУКЕН) — when implementing hotkeys in their apps, match keys by physical key code (winit `PhysicalKey::Code(KeyCode::KeyW)`), not by logical character, so W works as Й.

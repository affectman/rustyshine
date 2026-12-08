---
name: Rustyshine host panel
description: The host half of Rustylight, a dark panel that leads with what the host is doing and how to connect to it.
colors:
  bg: "#0b0e13"
  surface: "#151922"
  raised: "#1f2430"
  field: "#0f1319"
  line: "#2a3140"
  text: "#e8e6e3"
  strong: "#f6f3ec"
  muted: "#b5b9c2"
  dim: "#8a909c"
  label: "#c9c5bd"
  value: "#d6d2ca"
  accent: "#ffb547"
  accent-soft: "#ffcb80"
  on-accent: "#1a1206"
  accent-edge: "#ffb5478c"
  accent-glow: "#3a2a16"
  live: "#ff5d4f"
  live-text: "#ff8a7e"
  ok: "#4fd18b"
  ok-text: "#8fe0b0"
  warn-text: "#e0b27a"
  danger-surface: "#34191c"
  danger-text: "#ffbbaf"
typography:
  scene:
    fontFamily: "Fira Sans Extra Condensed, Fira Sans, system-ui, sans-serif"
    fontSize: "clamp(48px, 7.6vw, 96px)"
    fontWeight: 700
    lineHeight: 0.92
    letterSpacing: "0"
  headline:
    fontFamily: "Fira Sans Extra Condensed, Fira Sans, system-ui, sans-serif"
    fontSize: "clamp(38px, 5.4vw, 60px)"
    fontWeight: 700
    lineHeight: 0.98
    letterSpacing: "0"
  section-title:
    fontFamily: "Fira Sans Extra Condensed, Fira Sans, system-ui, sans-serif"
    fontSize: "clamp(26px, 3vw, 30px)"
    fontWeight: 700
    lineHeight: 1.05
  group-title:
    fontFamily: "Fira Sans Extra Condensed, Fira Sans, system-ui, sans-serif"
    fontSize: "24px"
    fontWeight: 600
    lineHeight: 1.1
  tile-title:
    fontFamily: "Fira Sans Extra Condensed, Fira Sans, system-ui, sans-serif"
    fontSize: "23px"
    fontWeight: 600
    lineHeight: 1.05
  numeral:
    fontFamily: "Fira Sans Extra Condensed, Fira Sans, system-ui, sans-serif"
    fontSize: "66px"
    fontWeight: 700
    lineHeight: 0.9
    fontFeature: "tnum"
  unit:
    fontFamily: "Fira Sans Extra Condensed, Fira Sans, system-ui, sans-serif"
    fontSize: "20px"
    fontWeight: 600
    lineHeight: 1.1
  lead:
    fontFamily: "Fira Sans, system-ui, sans-serif"
    fontSize: "18px"
    fontWeight: 400
    lineHeight: 1.5
  body:
    fontFamily: "Fira Sans, system-ui, sans-serif"
    fontSize: "16px"
    fontWeight: 400
    lineHeight: 1.5
  control:
    fontFamily: "Fira Sans, system-ui, sans-serif"
    fontSize: "16px"
    fontWeight: 600
    lineHeight: 1.2
  nav:
    fontFamily: "Fira Sans, system-ui, sans-serif"
    fontSize: "18px"
    fontWeight: 400
    lineHeight: 1.5
  badge:
    fontFamily: "Fira Sans, system-ui, sans-serif"
    fontSize: "14px"
    fontWeight: 600
    lineHeight: 1.2
  caption:
    fontFamily: "Fira Sans, system-ui, sans-serif"
    fontSize: "14px"
    fontWeight: 400
    lineHeight: 1.45
rounded:
  pill: "6px"
  control: "8px"
  ring: "10px"
  tile: "12px"
  sheet: "14px"
  capsule: "15px"
spacing:
  stack-xs: "8px"
  stack-sm: "16px"
  stack-md: "20px"
  stack-lg: "28px"
  column: "48px"
  block: "64px"
  gutter: "56px"
  gutter-compact: "20px"
  bar: "96px"
  bar-compact: "76px"
components:
  button-primary:
    backgroundColor: "{colors.accent}"
    textColor: "{colors.on-accent}"
    typography: "{typography.control}"
    rounded: "{rounded.control}"
    height: "44px"
    padding: "0 20px"
  button-primary-hover:
    backgroundColor: "{colors.accent-soft}"
  button-primary-large:
    height: "54px"
    padding: "0 26px"
  button-secondary:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.strong}"
    typography: "{typography.control}"
    rounded: "{rounded.control}"
    height: "44px"
    padding: "0 20px"
  button-secondary-hover:
    backgroundColor: "{colors.raised}"
  button-ghost:
    backgroundColor: "transparent"
    textColor: "{colors.muted}"
  button-ghost-hover:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.strong}"
  button-text-action:
    backgroundColor: "transparent"
    textColor: "{colors.muted}"
    height: "36px"
    padding: "0 4px"
  button-danger:
    backgroundColor: "{colors.danger-surface}"
    textColor: "{colors.danger-text}"
    rounded: "{rounded.control}"
    height: "44px"
  input-field:
    backgroundColor: "{colors.field}"
    textColor: "{colors.strong}"
    typography: "{typography.body}"
    rounded: "{rounded.control}"
    height: "50px"
    padding: "0 16px"
  segmented-track:
    backgroundColor: "{colors.field}"
    rounded: "{rounded.control}"
    padding: "3px"
  segmented-option:
    backgroundColor: "transparent"
    textColor: "{colors.muted}"
    rounded: "{rounded.pill}"
    height: "36px"
    padding: "0 16px"
  segmented-option-selected:
    backgroundColor: "{colors.line}"
    textColor: "{colors.strong}"
  toggle-track:
    backgroundColor: "{colors.raised}"
    rounded: "12px"
    width: "42px"
    height: "24px"
  toggle-track-on:
    backgroundColor: "{colors.accent}"
  top-tab:
    textColor: "{colors.muted}"
    typography: "{typography.nav}"
    padding: "10px 0"
  top-tab-selected:
    textColor: "{colors.strong}"
  section-tab:
    backgroundColor: "transparent"
    textColor: "{colors.muted}"
    rounded: "{rounded.control}"
    height: "46px"
    padding: "11px 14px 11px 18px"
  section-tab-selected:
    backgroundColor: "{colors.raised}"
    textColor: "{colors.strong}"
  tile:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.strong}"
    rounded: "{rounded.tile}"
    width: "188px"
    height: "250px"
    padding: "16px"
  preset-card:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.strong}"
    rounded: "{rounded.tile}"
    width: "188px"
    height: "300px"
    padding: "18px 18px 22px"
  preset-card-open:
    backgroundColor: "{colors.accent-glow}"
  plate:
    backgroundColor: "{colors.raised}"
    rounded: "{rounded.tile}"
    padding: "36px 34px 30px"
  gauge:
    backgroundColor: "{colors.surface}"
    rounded: "{rounded.tile}"
    padding: "18px 22px 20px"
  pin-cell:
    backgroundColor: "{colors.raised}"
    textColor: "{colors.strong}"
    rounded: "{rounded.tile}"
    width: "112px"
    height: "148px"
  sheet:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.text}"
    rounded: "{rounded.sheet}"
    width: "600px"
    padding: "30px"
  pill:
    backgroundColor: "#ffffff14"
    textColor: "{colors.text}"
    typography: "{typography.badge}"
    rounded: "{rounded.capsule}"
    height: "30px"
    padding: "0 14px"
  pill-ok:
    backgroundColor: "#4fd18b1f"
    textColor: "{colors.ok-text}"
  pill-live:
    backgroundColor: "#ff5d4f29"
    textColor: "{colors.live-text}"
  chip:
    backgroundColor: "transparent"
    textColor: "{colors.strong}"
    typography: "{typography.badge}"
    rounded: "{rounded.capsule}"
    height: "30px"
    padding: "0 12px"
  toast:
    backgroundColor: "{colors.raised}"
    textColor: "{colors.strong}"
    rounded: "22px"
    height: "44px"
    padding: "10px 20px"
---

# Design System: Rustyshine host panel

## Overview

**Creative North Star: "The Other Half of Rustylight"**

The panel is the host-side twin of the Rustylight launcher, not an admin page. It wears the client's own materials: a graphite ground, two lifted surfaces, Fira Sans Extra Condensed in caps for whatever the page is about, and one amber voice that marks focus and the single thing to do next. The home page is a scene rather than a dashboard. The host's state is set huge on the left ("Готов к подключению", or the device name while streaming), and how to connect sits on the right: the address on a raised plate, or live gauges, or four PIN cards while pairing. Everything below follows the client's wall and preset-strip grammar.

Density is split on purpose. What the owner must read from across the room is large: the state, the address, the PIN, the preset marks, the gauges. These are set in condensed numerals with the unit written out beneath them. Explanations are quiet 14–16px Fira Sans, and each one sits where its choice is made. Two modes, «Просто» and «Вручную», live in the top bar and are stored per browser. Manual mode reveals every encoder and network parameter in the same grammar; it is not a second, denser skin.

Confirmed rejections: the sidebar-of-forms admin dashboard, any light theme, and kicker or eyebrow pills above headings. The source of truth for the shared visual language is `clients/launcher/ui/theme.slint` and `components.slint` in the Rustylight repository. A value that exists there is inherited, not reinvented.

**Inherited from Rustylight:**
- **From `theme.slint`, verbatim:** all 19 palette colors, the two faces, the 56/20px gutter, the 96/76px top offset, the 720px compact threshold, the 10px radius and the 160ms quick duration.
- **From `components.slint`:** Button (44/54px, 8px corners, weight 600), Toggle (42×24, 18px knob), Segmented (well track, 6px line-colored pill), TextField (50px, amber border on focus), FocusRing (2.5px amber at a gap), Spinner, SectionTitle (30px/700) and Caption (14px).
- **From `pages.slint`, `wall.slint` and `app.slint`:** `label` and `value` (`#C9C5BD` / `#D6D2CA`), 188×250 tiles with their shadows and the six cover gradients, the amber-edge action tile, and the preset card (66px mark, ember gradient at 135°, 240ms). Also the PIN cells (112×148, plate shadow), the sheet (600px, 14px corners, 30px padding, 85% backdrop, 0 24px 60px shadow), the 240px settings column and the 46px side tab with its 3px amber bar.

**Host-specific:** the 960px breakpoint and all fluid `clamp()` headline sizes. The status line under the top bar and the «Просто/Вручную» switch. The address plate, gauges with meters, the encoder-test bars, the spec-sheet and fact rows, capability chips, the toast, the notice, the text-action and danger-fill buttons, and the wizard steps. The preset unit line, at 20px/600 in `dim`: the client's small line is 38px, too large for unit text like "NVENC · шейдер". The vertical preset strip on phones, where the client keeps a narrower horizontal strip.

**Key Characteristics:**
- Dark only (`color-scheme: dark`), the client's graphite palette verbatim.
- Amber is reserved for focus, the one primary action, the current selection and threshold warnings.
- Caps Extra Condensed headlines for the page's subject; sentence-case condensed titles for sections.
- Big tabular numerals with a dim unit line for every measured or chosen quantity.
- Depth through tonal steps (bg, surface, raised) plus the client's soft black drop shadows; no borders on tiles.
- Fast, decelerating motion (160ms quick, 240ms move, `cubic-bezier(0.16, 1, 0.3, 1)`), all of it collapsed to 0 under `prefers-reduced-motion`.
- CSP-clean: no inline styles, no `data:` URIs, fonts as separate woff2 files.

## Colors

Graphite neutrals carry the whole surface. The only hue comes from one amber family, four status signals, and the placeholder cover art.

### Primary
- **Rustylight Amber** (`accent`): focus rings, the single solid primary button per view, the selected top-tab underline, the 3px bar on the selected settings tab, a toggle in its on state, the current wizard step, links, the brand chevron, spinners and "tight" meter fills.
- **Amber Soft** (`accent-soft`): hover for the primary button, and the unit line of the open preset card ("NVENC · стандарт"). It also tints notes that call for attention, such as a game awaiting approval.
- **Ember Ink** (`on-accent`): text and the toggle knob on solid amber.
- **Amber Edge** (`accent-edge`): the 1px edge of action tiles ("Подключить устройство…") and of pending-approval cards. This is the client's wake/pair/connect tile border.
- **Ember Glow** (`accent-glow`): the start of the 135° gradient on the open preset card (glow → surface at 62%).

### Secondary
Status signals. They are never used as decoration. Each one has a text variant for setting words on the dark ground.
- **Live Red** (`live`) / **Live Text** (`live-text`): a session is streaming. Uses: the pulsing dot, the 2px ring around the streaming device's tile, an over-budget meter, and the status line while live.
- **Online Green** (`ok`) / **Online Text** (`ok-text`): online, supported or active. Uses: the idle-ready dot, «Сейчас» pills, ✓ chips, "с запасом" bars.
- **Caution Sand** (`warn-text`): offline status, unsaved changes, threshold verdicts ("впритык"), warn chips and notices.
- **Danger Wine** (`danger-surface`) / **Danger Text** (`danger-text`): destructive confirmations, form errors, error toasts.

### Neutral
- **Graphite** (`bg`): the page and the top bar, which fades from it to transparent. The sheet backdrop is the same color at 85% (`#0b0e13d9`).
- **Slate Surface** (`surface`): tiles, preset cards, gauges, sheets, secondary buttons, and hover on quiet controls.
- **Raised Slate** (`raised`): one step up. Used for the address plate, PIN cells, the selected settings tab, toast, toggle track and secondary-button hover.
- **Well** (`field`): recessed input and segmented-track fill, darker than the surface.
- **Hairline** (`line`): 1px borders, row rules, the selected segmented pill and meter tracks.
- **Bone** (`strong`): headlines, values, selected labels. **Paper** (`text`): body copy.
- **Fog** (`muted`): unselected tabs and secondary copy. **Ash** (`dim`): hints, units, placeholders, meta.
- **Linen** (`label`): field titles and lead paragraphs. **Parchment** (`value`): values under tile titles and in preset facts. Both come from the client's literal `#C9C5BD` / `#D6D2CA`.

### Named Rules
**The Amber Reservation Rule.** Amber marks focus, the one primary action, the current selection (top tab, settings tab, preset, wizard step, toggle on) and threshold warnings. It never decorates a heading, a container or a secondary emphasis. Two solid amber buttons in one view is a bug.

**The Cover-Art-Only Rule.** Beyond amber and the signals, hue enters only through the six placeholder cover gradients on device and game tiles. Surfaces stay graphite.

**The Dark Only Rule.** The panel ships one dark theme, like the client. It has no light palette and no `prefers-color-scheme` branch.

## Typography

**Display Font:** Fira Sans Extra Condensed 600/700 (fallback Fira Sans, system-ui)
**Body Font:** Fira Sans 400/500/600 (fallback system-ui)
**Mono:** ui-monospace, Cascadia Mono, Consolas, used for code-like values only

**Character:** A tall, tight condensed face shouts the subject and the numbers. The humanist Fira Sans beside it explains them in plain Russian. These are the same faces as the client, subset by `scripts/subset-panel-fonts.py` and served as five separate woff2 files at `/fonts/*`, embedded in the binary.

### Hierarchy
- **Scene** (700, `clamp(48px, 7.6vw, 96px)`, 0.92, uppercase, max 14ch): the home state and the wizard question. The GPU name on Quality is the same voice one notch down (`clamp(40px, 6.2vw, 84px)`, 0.95).
- **Headline** (700, `clamp(38px, 5.4vw, 60px)`, 0.98, uppercase): a page-level subject such as «КАК СТРИМИТЬ» or the Games title. The settings column title is the fixed equivalent (48px, 0.95). Sheet titles are 32px uppercase (26px on phones).
- **Section title** (700, `clamp(26px, 3vw, 30px)`, 1.05, sentence case): «Устройства», «Проверка кодирования». The selected settings section scales up to `clamp(32px, 3.4vw, 44px)`.
- **Group title** (600, 24px, 1.1): form groups inside a settings section, device-sheet parts and encoder-test modes. Session-detail groups use 22px.
- **Tile title** (600, 23px, 1.05): device and game tiles, with the color `#f3f1ec` taken from the client.
- **Numeral** (700, 66px, 0.9, tabular): preset marks (50px when longer than 4 characters, 48px on phones). Gauges use `clamp(48px, 5vw, 66px)`, PIN digits `clamp(64px, 8vw, 116px)`, and the address `min(84px, 15cqi)`.
- **Unit** (600, 20px, 1.1, `dim`): the line under a numeral, e.g. "NVENC · шейдер" or "Мбит/с, потолок". Gauges use `clamp(22px, 2.2vw, 30px)`.
- **Lead** (400, 18px, 1.5, `label`, max 52ch): the scene paragraph. Page intros use 17px in `muted`, max 68ch.
- **Body** (400, 16px, 1.5): everything else. Field titles are 16px in `label`.
- **Control / Nav** (600, 16px; nav 400, 18px, becoming 600 when current): button labels and top tabs. The segmented control uses 15px (500, or 600 when selected).
- **Badge / Caption** (600, 14px / 400, 14px, 1.45, `dim`): pills and chips; hints under fields (max 68ch).

### Named Rules
**The Caps-For-The-Subject Rule.** Uppercase Extra Condensed 700 names the page's single subject: the scene state, the GPU, the page headline, the sheet title, preset names. Section and group titles stay in sentence case. Letter-spacing is always 0.

**The Big Number Rule.** Measured or chosen quantities are set as condensed tabular numerals with the unit spelled out in a dim condensed line beside or below them (Гц, Мбит/с, мс). This covers preset marks, gauges, PIN digits, the address and encode times. The unit is never squeezed into a caption.

**The Room-For-Russian Rule.** Russian runs about 30% longer, so text wraps (`overflow-wrap: anywhere`) and is never ellipsized. The only exception is the address, which stays on one line and scales with its plate (`cqi`).

## Layout

**Shell.** A sticky top bar, 96px tall (76px on phones), on a three-column grid. The logo (amber chevron plus the «RUSTYSHINE» wordmark at 26px) sits left, text tabs sit in the center with 40px gaps, and the tools sit right: the «Просто | Вручную» segmented control, the RU/EN select and, when the panel is opened remotely, «Выйти». The bar's background fades from `bg` to transparent at its foot. Directly under it is the **status line**: 32px high, 15px text, a 10px dot plus one sentence. Its color follows the state: `muted` idle, `live-text` streaming, `warn-text` offline. This line is the only place global status lives. The page has a horizontal gutter of 56px (20px on phones), 24px top padding and 96px bottom padding. The shell is one column, at most 1600px wide including the gutters and centred in the window. The bar's contents, the status line, the page and the toast all sit on it through `--inset`, while the bar's fade still runs edge to edge. From 1200px the bar's grid is `1fr auto 1fr`, so the tabs sit on the column's centre line.

**Rhythm.** Page blocks sit 64px apart (48px on phones), with 20px between a block's head and its body. Form fields stack 20px apart, and a field's title sits 8px above its control. Strips of tiles and cards use a 16px gap. Columns are separated by 48px (64px for the home scene). Spec sheets, fact lists and tables are rows divided by 1px hairlines: 12–18px of vertical padding, a 150–220px label column, and the value on the right.

**Page compositions.**
- **Home:** a two-column scene (1.15fr : 0.85fr, min-height `clamp(420px, 58vh, 620px)`; pairing uses 1.3 : 0.7), then the device wall as a horizontal scroll strip with snap.
- **Quality:** the passport (GPU name, then codec chips, then a two-column spec sheet), the encoder test table, the preset strip, then per-device preset rows.
- **Games:** a grid wall of cover tiles, `repeat(auto-fill, minmax(188px, 1fr))`, with 28px rows and 16px columns.
- **Settings:** a 240px sticky side column (title, search, section tabs) beside content capped at 820px, with 48px between them. From 1712px, where the shell column stops growing, the pair is centred on the column as one 1108px unit.
- **Welcome:** max 1100px, numbered steps, one big question per screen, centred on the column from 1712px.

**Breakpoints.**
- 960px: the top tabs drop to a second row and scroll sideways. The settings column folds into a horizontal row of bordered tab chips, and the scene stacks into one column.
- 720px (the client's compact threshold): the gutter shrinks to 20px and the bar to 76px. The preset strip becomes a vertical list whose chosen card opens downwards. Spec and fact rows go single-column, and the games wall goes to two columns.
- 520px: sheets tighten to 22px/20px padding and their actions go full width.
- 420px: the wordmark hides and the chevron stays.

## Elevation & Depth

Depth comes mainly from tonal steps. Graphite `bg` is the floor. `surface` and `raised` lift content off it, and `field` sinks inputs below the surface. Anything that floats over the floor (tiles, preset cards, gauges, the address plate, PIN cells, sheets, the toast) also casts the client's soft, offset black shadow. There are no colored glows, with two exceptions: the 2px live-red ring around a streaming device's tile, and the ember gradient on the open preset card.

### Shadow Vocabulary
- **Tile** (`box-shadow: 0 9px 18px #00000099`): tiles, preset cards and gauges at rest.
- **Tile lifted** (`box-shadow: 0 20px 40px #00000099`): a hovered tile (which also moves −4px) and the open preset card.
- **Plate** (`box-shadow: 0 16px 30px #00000073`): the address plate and PIN cells, from the client's PIN page.
- **Sheet** (`box-shadow: 0 24px 60px #000000a6`): modal sheets, over a `#0b0e13d9` backdrop.
- **Toast** (`box-shadow: 0 8px 24px #00000080`): the status toast.

### Named Rules
**The Shadow-Not-Border Rule.** Tiles and cards are separated from the floor by shadow and tone, never by a 1px outline. The only edges are amber ones that carry meaning: an action tile, or a game pending approval.

## Shapes

Corners are gently rounded and step up with an element's size. Selected pills inside the segmented control and preset fact chips use 6px. Buttons, fields, tracks, settings tabs and notices use 8px. The default focus-ring corner (the client's `Theme.radius`) is 10px. Tiles, preset cards, gauges, the plate and PIN cells use 12px, and sheets use 14px. Pills and chips are full capsules (15px on 30px height), and so is the toast (22px on 44px). Focus rings follow the element's shape at a 4px gap, with a 16px corner around tiles and preset cards.

Borders are 1px `line`, and only on secondary controls: buttons, fields, the segmented track and chips. Rows are ruled with 1px hairlines. Icons are drawn on the client's 24-unit grid with a 2px round stroke at 20px; play and stop are filled. The brand mark is a 3px amber chevron.

## Components

### Buttons
Tactile and short, after the client's `Button`.
- **Shape:** 8px corners; 44px tall with 20px padding (large: 54px, 26px padding, 18px text); weight 600.
- **Primary:** solid amber with ember-ink text and no visible border. There is one per view: «Подключить устройство…», «Сохранить», a sheet's confirm.
- **Secondary:** slate surface with a 1px hairline and bone text.
- **Ghost:** transparent and muted.
- **Text action:** underlined muted text, 36px hit height ("Сбросить раздел", "Отозвать доступ…"). On hover the underline turns amber, or danger-text when the action is destructive.
- **Danger fill:** the wine surface with danger text. It is used only as the confirm button of a destructive sheet.
- **States:** hover lifts the fill one tone (primary goes to amber-soft, secondary to raised). Pressed moves the button 1px down. Disabled sets opacity to 0.55. Focus is the amber ring. Transitions use 160ms.

### Toggle and Segmented
- **Toggle:** the client's 42×24 track with an 18px knob. Off is a raised track with a hairline inset and a muted knob. On is an amber track with an ember-ink knob, sliding 18px in 160ms. The whole row (title plus hint) is the hit area and gets a faint surface wash on hover.
- **Segmented:** a well-colored track with a 1px hairline and 3px padding. Options are 36px, 15px text. The selected option is a hairline-colored 6px pill in bone at weight 600, so amber is never the selection fill here. The group has one tab stop, and arrow keys move the choice. This is the «Просто / Вручную» switch and every small either-or.

### Pills and Chips
- **Pills** are status flags. They sit on tiles and preset faces, or inline after a row's name (a GPU in diagnostics), and never above a heading. They are 30px capsules in 14px/600: neutral «Рекомендуем» on `#ffffff14`, «Сейчас» on `ok` at 12% with `ok-text`, «Идёт» on `live` at 16% with `live-text`.
- **Chips** are outlined capsules for capabilities and stream facts (H.264, HEVC, FEC 20%). A supported item gets a ✓ in green: `ok-text` with a green-tinted border. An unavailable one is struck through in `dim`, and a warning chip uses sand.

### Cards / Containers
- **Tile:** 188×250, 12px corners, no border, tile shadow, title and sub at the foot. The placeholder cover is a 160° two-tone gradient chosen by an FNV-1a hash of the title. The six pairs are `#2f5d7c→#0e1824`, `#7a1e5c→#120818`, `#4e6e78→#13262e`, `#3e7a5b→#132620`, `#8a5524→#1e120a` and `#4f5fc6→#0b1424`. Each carries a 150px translucent initial and a bottom scrim (`#0b0e13f2→transparent` at 58%). On hover the tile lifts −4px with the lifted shadow over 240ms. A streaming tile gets a 2px live ring. An **action tile** has an amber-edge border, a 30px amber icon and muted sub-text.
- **Address plate:** a raised card with plate shadow and 36/34/30px padding. The address is set in numeral style on one line, sized `min(84px, 15cqi)`. A hairline rule separates the GPU and codec summary below it.
- **Gauge:** a surface card holding a muted label, a big value with its dim unit, and a 4px meter. The meter fill is `muted` by default, amber past the warning threshold and live red when over budget, animated with `scaleX` over 600ms.
- **Sheet:** a native modal `<dialog>`, 600px wide (880px wide variant), 14px corners, a surface with a hairline, 30px padding and a 16px gap. It has an uppercase title, actions in a wrapping row, and closes from the backdrop. It enters by moving up 12px and scaling from 0.985 over 240ms. A danger sheet turns its title to danger-text. The sheet replaces `window.confirm()`.
- **Notice:** an 8px block on amber at 8% with sand text and an icon, used for caution only.

### Inputs / Fields
- **Style:** 50px tall, well fill, 1px hairline, 8px corners, 16px padding, bone text, `dim` placeholder. Select arrows are drawn with CSS gradients, not images.
- **Focus:** the border turns amber with no outer ring. This is the client's `TextField`.
- **Error / Disabled:** errors appear as 14px danger text under the field. A form-level error sits on the wine surface. Disabled sets opacity to 0.55.
- **Save bar:** the primary «Сохранить», then a quiet text action, then a 14px status output that turns sand while the form has unsaved changes.

### Navigation
- **Top tabs:** text only, 18px muted. Hover and current turn bone, and current is weight 600 with a 2px amber underline that scales in from the center over 240ms. On narrow screens the tabs scroll sideways on their own row.
- **Settings section tabs:** 46px rows with an icon and text, 8px corners. Hover gets a surface wash. The selected tab is raised, in bone at weight 600, with an amber icon and a **3px amber bar inset on its left edge**. That bar is the client's own side-tab grammar (pages.slint), accepted here on that basis. At 960px and below the tabs become bordered chips, and the selected chip trades the bar for an amber border.

### Preset Strip (signature)
The client's preset strip, shared by the Quality page, the wizard and the device sheet.
- **Face:** 188px wide, at least 300px tall, surface with tile shadow, 12px corners. From top to bottom: status pills, the big **mark**, a **unit line**, the uppercase name (30px/700) and a 15px `value` caption. Examples: «P3» / «NVENC · шейдер», «Авто» / «всё по умолчанию», «4:4:4» / «цвет без потерь», «40» / «Мбит/с, потолок».
- **Open:** the chosen card widens with a detail panel up to 352px, which slides in from −8px. The panel holds a summary, fact chips on `#0b0e138c`, a green "in use" line and the reasons. The card's background turns into the ember gradient, its unit line turns amber-soft and it takes the lifted shadow. Choosing a preset only opens its card; nothing is applied until the user confirms.
- **Behavior:** the strip is a radiogroup with one tab stop and arrow keys. Focus is a 3px amber ring at a 4px gap. A strip that runs past its edge fades out over its last 72px instead of clipping glyphs. An unavailable preset sits at opacity 0.55.
- **Phones (≤720px):** the strip stacks vertically, the flags go into a row, the mark drops to 48px and the chosen card opens downwards.

### Session Scene and PIN (signature)
- The scene title rises in from 10px over 240ms. While streaming, it gains a live dot at 0.16em and a secondary app line (condensed 600, `clamp(26px, 2.8vw, 34px)`, `label`), followed by mode text and chips.
- **PIN:** four raised 12px cells (`clamp(64px, 9vw, 112px)` × `clamp(86px, 12vw, 148px)`) with plate shadow. An empty cell shows a 14px hairline dot. The current cell gets the amber ring and a blinking 3px amber caret. A transparent input lies over all four cells.

### Status Indicators and Toast
- **Dot:** 10px. Green when online, live red with a 1.8s pulse when streaming, a hollow `dim` ring when idle, a hollow amber ring when offline.
- **Toast:** a 44px capsule fixed at the bottom-left gutter, raised, that enters by moving up 16px. Errors use the wine surface.
- **Spinner:** 16px, a 2px amber arc on an amber track at 25%.

## Do's and Don'ts

### Do:
- **Do** take every color from the theme tokens and look in `theme.slint` / `components.slint` first when a new control is needed; host-only pieces (gauges, chips, spec sheets, toast) follow the same hand.
- **Do** keep amber to focus, the one primary action, the current selection, toggles-on, links and threshold warnings (The Amber Reservation Rule).
- **Do** put the host's state in the status line under the top bar: one dot and one sentence, `live-text` while streaming and `warn-text` when offline.
- **Do** build preset cards as mark + unit line + uppercase name + caption, and let choosing open the card without applying it.
- **Do** stack the preset strip vertically at ≤720px and let the chosen card open downwards.
- **Do** mark the selected settings section with the raised fill and the 3px amber bar on its left edge; below 960px use an amber border on the tab chip instead.
- **Do** set measured values as condensed tabular numerals with units written out (Гц, Мбит/с, мс), and separate metadata with "·", dimensions with "×", dialog-opening actions with "…".
- **Do** give every interactive element the amber focus ring (2.5px at a 4px gap; 3px on tiles and preset cards), and give radio groups one tab stop with arrow-key movement.
- **Do** keep all styling in CSS files; pass dynamic values as custom properties set through CSSOM (`style.setProperty("--fill", …)`), and serve fonts as separate woff2 files under `/fonts/*`.
- **Do** expose expert parameters through «Вручную» in the same components rather than in a separate layout.

### Don't:
- **Don't** ship a light theme or a `prefers-color-scheme` branch; the panel is dark only, like the client.
- **Don't** put kicker or eyebrow pills, or small caps labels, above headings; pills are status flags on tiles, preset faces and row names.
- **Don't** use amber on headings, containers, ambient glows or secondary labels.
- **Don't** add a colored side stripe to cards, notices or list rows; the 3px bar belongs to the selected settings tab only.
- **Don't** rebuild the sidebar-of-forms admin dashboard; the 240px column exists only inside Settings.
- **Don't** use `style=` attributes, inline `<style>`, `data:` URIs or third-party font hosts; the CSP is `default-src 'self'; style-src 'self'`.
- **Don't** outline tiles or cards with a 1px border to separate them; use tone and the tile shadow.
- **Don't** truncate Russian strings with an ellipsis; wrap them.
- **Don't** invent cover art, game screenshots or benchmark numbers; placeholders are gradient plus initial.

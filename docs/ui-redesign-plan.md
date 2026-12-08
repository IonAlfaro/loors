# UI review and redesign plan

Review of every screen in a browser (Vite dev server, no backend, 1440x900 and 1100x700, dark theme). Screens covered: Agent mode (empty state), Studio (empty, New workflow dialog, canvas with Inspector, AI Architect tab, expanded console), Settings (General, Models & AI, APIs / Cloud, MCP Servers, Local runtime, Updates).
Not covered (needs the desktop app with data): a running agent conversation, Files/Diff/Browser right panel, Downloads dock, Human gate, Workflow I/O, Recovery notice, light theme.

## What is already good
- Real design tokens (`--bg/--panel/--text/--accent`, `--fs-*`, `--r-*`), dark and light themes, one accent colour. Nearly every size and radius uses a token.
- The Agent empty state and the Settings modal are clean and consistent.

## Problems found

### P1 - Structure
1. **Three places for "panels".** The rail has two panel-toggle icons (left/right), the Studio has its own palette/inspector, and Agent mode has a different left/right pair. The same two icons mean different things per mode and sit among global actions (Inbox, Models, Settings).
2. **Rail mixes navigation and commands.** Mode tabs (Agent, Studio) sit with toggles, Inbox, Models and Settings in one column with no grouping or labels. "Models & AI" exists both as a rail icon and as a Settings tab (two entry points to the same screen).
3. **Studio is four-column crowded.** Rail + palette (~240px) + inspector (~330px) + console. At 1100px wide the canvas is crushed to about 300px: nodes are cut off and the zoom toolbar overlaps a node. There is no auto-collapse breakpoint.
4. **Palette is a 100+ item flat list** with 18 items in "Essentials" and a search box; categories are collapsed by an arrow only. Hard to scan, no icons grouping by colour meaning.
5. **Inspector is a long form.** Agent node: name, run button, overview, model, ports, resources, system prompt, variable chips, tool presets, tool list... all expanded at once. The most important fields are not distinguished from advanced ones.

### P2 - Visual noise
6. **Too many chip styles**: green outlined buttons ("+ Skill", "+ MCP", tool presets), bordered variable chips, status pills ("2 steps left"), tags. Four to five chip looks for different meanings.
7. **Too many bordered containers**: nearly every block has a border + a panel background; nesting cards in cards (Inspector sections, Settings rows) makes the screen heavy. Use spacing and dividers instead of boxes.
8. **Competing greens**: accent green for primary, selected, running, success, model chips and node borders at once, so "what is selected / running / OK" is not distinguishable.
9. **Small, low-contrast text**: much text is 10-11px in `--muted`/`--subtle` on dark panels (palette hints, ports, section labels). Section labels in capitals with letter spacing are used inconsistently.
10. **Canvas controls**: zoom, Arrange, hide-edges and minimap overlap each other and nodes in small windows; minimap shows blank blocks.

### P3 - Consistency and states
11. **Error banner "Error: Not Found" appears raw** in Agent mode, Models, APIs, MCP and Updates when the backend is unreachable. It is a dev-server artifact but shows there is no friendly offline/error state; the same red box is used for info, warnings and errors.
12. **Empty states vary**: Studio has a centred card with two buttons, the right panel repeats "Start a harness" with a third entry point, the Agent mode has a hero. Three different patterns for "nothing here".
13. **Button hierarchy**: primary green appears 2-3 times per screen (e.g. Studio empty: "New harness", "Create a starter harness", plus in the dialog "Build it").
14. **Mixed language/labels**: rail says "Agent" and "Studio" while the tooltip says "Harnesses"; "Harness", "workflow" and "flow" are used interchangeably in the UI.
15. **CSS is one 14k-line file** with 55 `!important`, 5 `:root` blocks and 16 media queries; hard to restyle safely.

## Plan

### Phase 0 - Foundations (1-2 days, low risk)
- Add a short spacing scale (`--sp-1..8`), elevation tokens and a type scale that drops 10px (min 11px, body 13px).
- Define the semantic colours: accent = primary action only; selected = neutral highlight (`--panel-3` + accent left bar); running = amber; ok = success. Remove accent from decorative chips.
- Two chip variants only: **tag** (neutral, no border) and **status** (coloured dot + text). Replace the others.
- Split `index.css` into `styles/{tokens,layout,rail,studio,agent,inspector,modals,...}.css`, remove `!important`s one by one. No visual change in this step.

### Phase 1 - Shell and navigation (2-3 days)
- Rail: top = Agent, Studio (labelled); bottom = Inbox, Settings only. Remove Models from the rail (open it from the model picker and Settings), remove the two panel toggles from the rail and put each toggle in the header of the panel it controls.
- Unify naming: "Agent" and "Studio" everywhere (tooltips, tabs, docs); "workflow" for the user-facing object, "harness" only in docs.
- One top bar per mode: title/breadcrumb on the left, mode actions on the right (Run, Save, Files/Diff/Browser).

### Phase 2 - Studio (3-5 days)
- Responsive layout: below ~1200px the palette becomes an overlay opened by a "+" button on the canvas; below ~1000px the Inspector also overlays. Minimum canvas width enforced.
- Palette: group by purpose with icon headers, 6-8 "Essentials" only, rest behind categories; show description on hover only; drag handle affordance.
- Inspector: progressive disclosure. Top: name + Run. Sections as accordions: **Basics** (model, task/prompt) open, **Tools**, **Resources**, **Advanced** collapsed. Tool presets as a single segmented control instead of six chips.
- Canvas: one compact floating toolbar bottom-left (zoom, fit, arrange); minimap collapsed by default; console as a dock with a clear header and resize handle.
- One empty state: only the centre card; remove the right-panel duplicate.

### Phase 3 - Agent mode (2-3 days)
- Keep the hero empty state, but make the composer the single focus: move model/effort/mode/permission controls into one compact row with consistent popovers; hide secondary icons until hover.
- Left sidebar: projects as a tree with a clear "New conversation"; right panel (Files/Diff/Browser) as tabs inside one panel instead of three header buttons.
- Review a real running conversation (tool activity, diffs, approvals) with data and fix density there.

### Phase 4 - Settings and modals (1-2 days)
- Settings: keep the sidebar layout; replace boxed rows with a flat list (label left, control right, divider). Group "Models & AI", "APIs / Cloud" and "Local runtime" under one "Models" section with sub-tabs.
- Error/offline banner component with three levels (info, warning, error), a friendly message and a retry action; never show raw "Error: Not Found".
- Modal sizes standardised (sm/md/lg), same header/footer pattern, one primary button.

### Phase 5 - QA
- Screenshot every screen at 1100, 1440 and 1920, dark and light, with Playwright (`e2e/screens.spec.ts`) and keep the images as visual regression baselines.
- Contrast check (WCAG AA) on `--muted` and `--subtle`; keyboard focus rings; reduced motion for the spinning brand icon.

## Suggested order
Phase 0 -> Phase 2 responsive layout (biggest visible defect) -> Phase 1 -> Phase 2 Inspector -> Phase 3 -> Phase 4 -> Phase 5.
Each phase is an independent change; none touches backend or behaviour.

---

# Addendum - placement of elements (where things live)

Based on the real-data screenshots in `docs/screenshots/` (Agent mode, Studio) and the header code (`AppRail.tsx`, `WorkspaceHeader.tsx`, `StudioWorkspace.tsx`, `studioShell.tsx`). Not seen with a live conversation, Files/Diff/Browser panes, Downloads dock, Human gate or the I/O modal.

## A. The two collapse buttons in the rail
- They sit in the bottom group of the global rail, between the mode tabs and Inbox/Models/Settings, so they look like global actions. They are not: they act on *whichever panels the current mode has* (Agent: sessions list / Files-Diff-Browser; Studio: palette / Inspector). The same two icons mean different things per mode.
- The icons are nearly identical (a rectangle with a bar on the left vs on the right) and 400-600 px away from the panel they control. You cannot tell which one does what without hovering.
- In Agent mode the right toggle duplicates the Files / Diff / Browser buttons in the header (clicking the active one closes the panel). Two controls, one state.
- In Studio there are *four more* collapse mechanisms: palette section chevrons, the console chevron, the Inspector "expand" button, and the minimap/hide-edges toggles. Collapsing is solved five different ways.
- **Proposal:** remove both buttons from the rail. Put a panel-toggle icon at the outer edge of each panel's own header (left panel header: top-left; right panel header: top-right), the usual convention in editors. Keep the shortcuts (Ctrl+B, Ctrl+Shift+B). In Agent mode, Files/Diff/Browser become the right panel's tabs and the header keeps a single "Panel" toggle. Console keeps its own chevron (it is bottom, not a side panel).

## B. The loaded-model pill in the top bar
- It is rendered by `statusCluster` in the header of **both** modes: `Loaded: <name> [runtime tag] [x]`, plus a loading bar, plus run pills ("Harness running", "Agent: ..."). Up to three pills can stack in the top-right, next to Save, Library and Run.
- It is long (prefix "Loaded:", model name, runtime tag, unload X), and the `x` looks like "close" but means "unload from VRAM" - easy to hit by mistake, expensive to undo (reload takes a while).
- The model appears in **four** places: the pill, the composer model picker (Agent), the Inspector Model field (Studio), and the Models entry in the rail. Only the pill shows *what is actually in memory*, the others show *what is selected*; the UI does not explain the difference. Cloud models (Anthropic in the screenshot) never show in the pill at all.
- **Proposal:** replace the pill by a compact status chip at the bottom of the rail (or a status bar): dot + short name, tooltip with runtime/context, click opens a popover with Unload and "Manage models". Show it only for local models in memory. Run/Load progress goes to the same place as a thin progress line instead of a second pill. The top bar keeps only what is about the current document.

## C. Top bars
- **Agent header**: `project / title` on the left, Files/Diff/Browser on the right. The project crumb is also the project picker, and the composer has *another* project picker ("web-shop") - duplicated.
- **Studio header**: tabs + notice text + status pills + Library + Save + separator + Run, all in one row that competes with tab titles for width. "Library" (open folder icon) and "Save" are icon-only and visually identical in weight to the tab-close buttons.
- Studio has a second header row inside the right panel (Inspector | AI Architect tabs + expand), plus the inspector's own title row. Three stacked headers on the right.
- **Proposal:** Studio header = tabs on the left, `Save`, `Run` on the right only; status moves out (B), Library goes into the "+" menu of the tabs ("New / Open from library / Import"). Remove the duplicate project picker from the composer (keep the one in the header) or the reverse, not both.

## D. Left rail and sessions list
- The rail has a top "brand" icon that spins when running, which looks like a refresh button but does nothing.
- Models and Settings are separated from mode tabs by a spacer and two toggles; Inbox is hidden in the desktop app, visible in browser mode - inconsistent.
- Agent mode left panel: "New conversation" is the loudest element on screen (full-width green) next to an almost empty list; the "Projects" section label and its add-folder icon are very small. Fine when there are many sessions, heavy when there are few.
- **Proposal:** brand icon static (no spin; use the run dot on the mode tab, already there). Rail = Agent, Studio (top) / Inbox (when relevant), Settings (bottom). "New conversation" as a secondary button + `+` in the list header.

## E. Composer (Agent)
- Bottom row has: attach `+`, model, effort, project, mode (Agent), permissions (Ask), a settings cog in some states, Context, send. Eight controls in one line with equal weight; the three that change rarely (mode, permission, effort) compete with the model, which changes most.
- **Proposal:** left = `+`; centre = model; right = one "tune" popover that holds effort, mode, permissions; Context ring and Send stay. Project stays in the header.

## F. Studio canvas
- Bottom-centre floating toolbar (zoom, fit, Arrange, hide-edges) + bottom-right minimap + bottom "Logs/Diff/Reports/Swarm" dock + bottom-left React Flow credit: all in the same 80 px strip. In narrow windows they collide (seen at 1100 px).
- "Run" is top-right of the header but the run *result* (Logs) is bottom of the centre column; there is no visual link between them.
- **Proposal:** toolbar bottom-left, minimap hidden by default (toggle on the toolbar), console as a resizable dock that opens automatically on Run.

## Updated order of work
1. Rail + panel toggles (A, D) - small change, removes the most confusion.
2. Model status chip (B) and top bars (C).
3. Composer (E).
4. Canvas strip (F), then the rest of the plan above.

## Progress
- Done: Studio side panels float below 1200/1000 px; panel toggles moved from the rail to the outer edges of the view headers (`PanelToggle`). Model status chip moved from the top bar to the rail (`ModelStatusChip`). Studio header: Library moved into the "+" menu (`TabAddMenu`); Agent header project is a label (composer owns the picker). Composer: effort, mode and permissions grouped on the right, model alone on the left. Canvas: toolbar bottom-left, minimap off by default with a toolbar toggle. Inspector Agent node: Tools, Resources, Advanced are collapsible groups; Agent work-mode icon is `Bot` (was `Boxes`, same as Models). Settings rows are flat (divider instead of boxes); dead model-pill CSS removed. Notice component (error/warning/info, dismiss, action) replaces ad hoc error blocks in Agent feed, Models, MCP, Runtime, Update; palette split into Essentials + Flow & Data. Remaining from the plan: Phase 0 (tokens, split index.css), Inspector sections, palette grouping, Settings flatten, error banner, QA screenshots.

## Status (0.1.30)
Done: responsive Studio panels, panel toggles in the view headers, model status chip, tab "+" menu, composer grouping, canvas toolbar, folded Agent inspector, flat Settings rows, `Notice` component, palette split, `src/index.css` split into `src/styles/*` (compiled CSS is byte-identical), opt-in screenshots (`e2e/screens.spec.ts`), shell e2e tests (`e2e/shell.spec.ts`).
Not done: spacing scale tokens (nothing consumes them yet), the remaining `!important`s, migrating the other `hw-error` blocks to `Notice`, contrast audit of `--muted`/`--subtle`, a coral/purple palette (tried and rejected).

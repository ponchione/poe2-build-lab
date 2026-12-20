# 19 Live banners stop covering the workbench

- Status: proposed, not started. Source references are at `64d8862`. The screenshot `audit-workbench-1440.png` (not committed) was taken from the owner's UI server running `64d8862`.
- Depends on: nothing.
- Files touched: `web/index.html`, `web/styles.css`, `web/panels/live_attribute_picks.js`, `web/app.js` (only if mounting changes), `web/ui.test.mjs`, this spec, `README.md` in this folder.
- Parallel with: 15, 16, 17, 18, 20.

## Goal

The companion banners (scan gear, share code, new character, Spirit gap, attribute picks, tree resync) never cover the header, the tree toolbar, the inspector tabs or the stat cards. The attribute-picks banner is one line, "4 attribute picks to confirm", with a Review button that opens the existing picks form in a modal dialog. Today that form covers the workbench after every new attribute node the owner allocates.

## Evidence

The owner's live UI at 1440×900, Split layout, with the deadeye character's four unconfirmed attribute nodes (1140, 15507, 48401, 10909):

- The attribute-picks banner renders the full form: a 680×190 px panel at the top centre, roughly x 380–1060 and y 58–247.
- It covers the tree toolbar's What-If and Reset buttons, the "Stats & Audit" tab button and most of the Full DPS stat card.
- It comes back after every newly logged attribute node, because "Later" only hides the current set of picks (`dismissedSig`, `web/panels/live_attribute_picks.js:45-66`).
- The banner host itself is the problem for every banner. Even a one-line, 680 px banner at `inset-block-start: 58px` lands on the row that holds the tree toolbar and the inspector tabs.

## Current behavior

- `web/index.html:51` mounts `<div id="companion-banner-mount" class="companion-banner-host">` after `<main class="workspace-grid">`. `companion_view.js:9` renders the six banner slots into it (`data-scan-gear-banner`, `data-share-banner`, `data-new-char-banner`, `data-spirit-gap-banner`, `data-attr-picks-banner`, `data-tree-resync-banner`).
- `.companion-banner-host` (`web/styles.css:3114-3125`) is `position: fixed`, at `inset-block-start: 58px`, centred with `translateX(-50%)`, `z-index: 45`, and `max-inline-size: min(680px, calc(100vw - 24px))`. It overlays whatever is under it.
- Play layout collapses the tree pane (`web/app_chrome.js:63-70`, class `tree-collapsed`), and Tree layout collapses the inspector dock (`dock-collapsed`). The banners must stay visible in all three layouts, so they cannot move into the tree pane.
- `renderAttributePicksHtml` (`web/panels/live_attribute_picks.js:20-43`) renders the copy, one fieldset per pick with Str/Dex/Int radios and a Show button, then "Confirm picks" and "Later". Offline, it renders a text list. `mountAttributePicksBanner` (`:45-66`) wires submit, Show (`onFocusNode`) and Later.
- `web/panels/live_dialogs.js` already has the native modal pattern: `<dialog class="modal-dialog" closedby="any">` (`:66`, `:88`), `openNativeModalDialog` (`:127`) and `attachNativeModalBehavior` (`:152`).
- `web/ui.test.mjs` has no test for the attribute-picks banner.

## Design

- Read `.agents/skills/modern-web-guidance/SKILL.md` before editing `web/`.
- **Banner placement:** render `#companion-banner-mount` in normal flow between `#header-mount` and `<main class="workspace-grid">`, as a full-width row that takes height only when a banner is visible. A banner then pushes the workspace down by its own height instead of covering it, in every layout. Remove `position: fixed`, the transform and the `z-index` from `.companion-banner-host`. Check that the tree canvas re-fits when the row appears or disappears; it should already follow its container's size.
- **Attribute-picks banner online:** one line holding the `ATTRIBUTE PICKS` badge, the text "N attribute picks to confirm" ("1 attribute pick to confirm" for one), a Review button and Later. Review opens a `<dialog class="modal-dialog" closedby="any">` containing today's form unchanged: the copy, the fieldsets, Show, Confirm picks and Later. Use `openNativeModalDialog` and `attachNativeModalBehavior` from `live_dialogs.js`.
- **Show inside the dialog:** close the dialog, then call `onFocusNode`, so the node is visible on the tree. Reopening Review keeps the radio choices the owner made. Keep them in the mount's state, not only in the DOM.
- **After Confirm:** keep today's behavior (busy state, toast, banner clears). Close the dialog when the request succeeds, and keep it open with the error toast when it fails.
- **Offline:** keep today's text list inside the banner. The offline bundle has no Review button and no dialog.
- **Other banners:** keep their content unchanged. They must still fit on one line at 1440 px. If one wraps to more than two lines at 1024 px, report it and do not change it here.

## Out of scope

- What the banners say, except the attribute-picks summary line.
- The picks API and the confirm route.
- HUD toasts.

## Build steps

1. Read the modern-web-guidance skill.
2. Move the banner host into normal flow (`web/index.html`, `web/styles.css`). Check all three layouts.
3. Split `renderAttributePicksHtml` into the one-line banner and the dialog form, and wire Review, Show, Confirm and Later in `mountAttributePicksBanner`.
4. Add the test below, watch it fail on `64d8862`, then pass.
5. Take the screenshots below and inspect them.
6. Delete this spec and move it to "Landed" in the README, in the same commit.

## Verification

- **Test:** add `attribute picks banner is one line and opens the form in a dialog` to `web/ui.test.mjs`, following the file's existing render tests. Assert:
  - online with four picks, the banner HTML has the summary text and a Review button, and no fieldset or radio;
  - the dialog form has four fieldsets with the given picks preselected and the Confirm picks button;
  - offline, the banner has the text list and no Review button;
  - with one pick, the text is singular.

  It catches two plausible wrong implementations: collapsing the banner but dropping the form, and showing the full form inline in the offline bundle.
- **Screenshots:** with `make ui-smoke` passing, start a UI server on a scratch workspace that has a character with four unconfirmed attribute picks. Copy a character directory to a scratch root; never write under `builds/`. Capture:
  1. Split at 1440×900, banner showing. The header, tree toolbar, inspector tabs and stat cards must be fully visible.
  2. The Review dialog open.
  3. Play layout at 1440×900, banner visible above the inspector.
  4. Tree layout at 1024×768.

  Inspect each with an explicit check that nothing is covered. Save them under `.git/poe2-verify/s19/` and list them in the commit message.
- **Gates:** `node --test web/ui.test.mjs`, `make ui-smoke`, `make check`, `make check-full`, `make promises`.

## Done when

- [ ] No banner overlaps the header, the tree toolbar, the inspector tabs or the stat cards in any layout at 1440×900 or 1024×768.
- [ ] The attribute-picks banner is one line online and opens the form in a dialog. The offline bundle keeps the text list.
- [ ] The new UI test fails on `64d8862` and passes with the change.
- [ ] Screenshots are captured and inspected.
- [ ] This spec is deleted and the README lists it under "Landed".

## Open questions

- In-flow banners shift the workspace down by a banner's height while it shows. Recommended: accept the shift. The alternative is an overlay confined to the tree canvas, which disappears in Play layout, where the owner spends time in game.

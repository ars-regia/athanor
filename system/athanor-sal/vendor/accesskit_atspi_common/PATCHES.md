# accesskit_atspi_common 0.21.0, patched

The published crate `accesskit_atspi_common` 0.21.0 (crates.io, `MIT OR Apache-2.0`, sha256
`52c182f9c282ac9c5638d876d551d15e5f7d397ec263349a0c6a2b61595dd5e4`, AccessKit commit
`ce8164ba92995cfa86005b6259115e08c8244253`, `adapters/atspi-common`), with four changes. The
licence files come from the AccessKit repository at that commit, as the published crate carries
none. `[patch.crates-io]` in the repository's root `Cargo.toml` and in
`system/athanor-sal/gallery/Cargo.toml` puts it in place of the published crate.

## 1. The expanded and has-popup states

### Why

The AT-SPI bridge maps neither a node's `expanded` nor its `has_popup` to an AT-SPI state, so
Orca cannot say "collapsed button" for the dock's menu buttons, nor "opens popup" for them and
for a text field with its edit menu, as it does for GTK's (Athanor #638, #719;
`doc_own_stack.md` OS7 and OS8). Neither 0.21.1 nor AccessKit's main of 2026-11-03 (`52d3ee49`)
maps them.

### The change

`src/node.rs`, at the end of `NodeWrapper::state`, as W3C Core-AAM 1.2 maps `aria-expanded`
(`STATE_EXPANDABLE`, and `STATE_EXPANDED` when true) and `aria-haspopup` (`STATE_HAS_POPUP`), and
as GTK 4 exposes its menu buttons: no `STATE_COLLAPSED`, which Orca does not need to say
"collapsed". The state-change events follow without another change, as `notify_state_changes`
compares the old and new state sets.

```diff
--- a/src/node.rs
+++ b/src/node.rs
@@ -385,6 +385,16 @@
             atspi_state.insert(State::Focused);
         }
 
+        if let Some(expanded) = state.data().is_expanded() {
+            atspi_state.insert(State::Expandable);
+            if expanded {
+                atspi_state.insert(State::Expanded);
+            }
+        }
+        if state.has_popup().is_some() {
+            atspi_state.insert(State::HasPopup);
+        }
+
         atspi_state
     }
```

`athanor-sal`'s test `a11y::tests::a_menu_button_and_a_field_reach_at_spi_with_their_popup_states`
fails without it.

### Upstream

- AccessKit#824: a combo box's value, and the expanded and collapsed states, do not reach screen
  readers (open).
- AccessKit#665: adds the expandable, expanded and collapsed states (open, not merged); this
  patch leaves out the collapsed state, which Core-AAM does not map, and adds has-popup.
- Athanor's proposal of this change, has-popup included, is a comment on AccessKit#824.

## 2. The focus before the window activation

### Why

When a window takes the keyboard back, from a dialog that closed, GTK 4.20 reports
`state-changed:focused` on the widget that takes the focus before `state-changed:active` and
`window:activate` on its window. With that order Orca says the window's name and role ("Galleria
cornice" in Italian); with the bridge's, the activation first, it says only the name (Athanor
#1123). `accesskit_consumer` reports a tree's focus only while its host is focused, so the
application cannot order the two itself: the bridge emits both from one call of
`AdapterChangeHandler::focus_moved`. Neither 0.21.1 nor AccessKit's main of 2026-11-09
(`dea4384134abe5d7b0734f56a0fdd8b80a16dfdd`) changes that order.

### The change

`src/adapter.rs`, `AdapterChangeHandler::focus_moved`: the new focus, and its text selection, are
emitted before the window is activated. A window deactivated still is before the old focus is
cleared.

```diff
--- a/src/adapter.rs
+++ b/src/adapter.rs
@@ -322,6 +322,11 @@
     }
 
     fn focus_moved(&mut self, old_node: Option<&NodeRef>, new_node: Option<&NodeRef>) {
+        if let Some(node) = new_node {
+            self.adapter
+                .emit_object_event(node.id(), ObjectEvent::StateChanged(State::Focused, true));
+            self.emit_text_selection_change(None, node);
+        }
         if let (None, Some(new_node)) = (old_node, new_node) {
             if let Some(root_window) = root_window(new_node.tree_state) {
                 self.adapter.window_activated(&NodeWrapper(&root_window));
@@ -331,11 +336,6 @@
                 self.adapter.window_deactivated(&NodeWrapper(&root_window));
             }
         }
-        if let Some(node) = new_node {
-            self.adapter
-                .emit_object_event(node.id(), ObjectEvent::StateChanged(State::Focused, true));
-            self.emit_text_selection_change(None, node);
-        }
         if let Some(node) = old_node {
             self.adapter
                 .emit_object_event(node.id(), ObjectEvent::StateChanged(State::Focused, false));
```

`athanor-sal`'s test `a11y::tests::a_window_taking_the_keyboard_back_reports_the_focus_before_its_activation`
fails without it.

### Upstream

No AccessKit issue or pull request covers this order as of 2026-11-13; proposing it is the
maintainer's decision.

## 3. The expanded state with the focus

### Why

GTK 4.20 reports `state-changed:expanded` on a menu button the first time it takes the focus,
and Orca says "collapsed" after the button then, and not when it takes the focus again: its
reference walks of the bar, the dock and the gallery hold that line once for each button
(`forge/test/shell/golden/orca/`). The bridge
reports the expanded state only when it changes, so Orca never says it for a Sal surface, and
AX6 of `doc_accessibility.md` asks for a control's state, expanded included, as GTK conveys it.
Neither 0.21.1 nor AccessKit's main of 2026-11-09 reports it with the focus.

### The change

`src/adapter.rs`, `AdapterChangeHandler::focus_moved`: a node that takes the focus for the first
time since it was added, and has an expanded state, reports it after the focus. `Adapter` keeps
the nodes that have taken the focus (`focused_once`), and `remove_node` forgets a removed one.
The diff below is the focus change; the field, its two helpers and the line in `remove_node`
go with it.

```diff
--- a/src/adapter.rs
+++ b/src/adapter.rs
@@ -325,5 +325,9 @@
         if let Some(node) = new_node {
             self.adapter
                 .emit_object_event(node.id(), ObjectEvent::StateChanged(State::Focused, true));
+            if let Some(expanded) = node.data().is_expanded() {
+                if self.adapter.first_focus(node.id()) {
+                    self.adapter
+                        .emit_object_event(node.id(), ObjectEvent::StateChanged(State::Expanded, expanded));
+                }
+            }
             self.emit_text_selection_change(None, node);
         }
```

`athanor-sal`'s test `a11y::tests::a_menu_button_taking_the_focus_reports_its_expanded_state`
fails without it.

### Upstream

No AccessKit issue or pull request covers it as of 2026-11-16; proposing it is the maintainer's
decision.

## 4. A scroll view is a scroll pane

### Why

The bridge maps `Role::ScrollView` to AT-SPI's panel, the role of a group, where GTK 4 reports
its `GtkScrolledWindow` as a scroll pane: the references of GTK surfaces hold one for each
scrolled area (`forge/test/shell/golden/atspi/`). The AX17 walk of `doc_accessibility.md` judges a
control scrolled out of view by the viewport of the scroll pane that holds it
(`forge/test/shell/atspi_check.py#problems`), so a Sal scroll that reads as a panel leaves the
rows below it failing for lying outside the window. Core-AAM maps no ARIA role to a scroll view;
the role only says what GTK says. Sal emits no `Role::TabPanel`, the other role mapped to scroll
pane, so the role names its scroll alone. Neither 0.21.1 nor AccessKit's main of 2026-12-09 maps
it so.

### The change

`src/node.rs`, `NodeWrapper::role`:

```diff
--- a/src/node.rs
+++ b/src/node.rs
@@ -221 +221,2 @@
-            Role::Pane | Role::ScrollView => AtspiRole::Panel,
+            Role::Pane => AtspiRole::Panel,
+            Role::ScrollView => AtspiRole::ScrollPane,
```

`athanor-sal`'s test `a11y::tests::a_scroll_reaches_at_spi_as_a_scroll_pane` fails without it.

### Upstream

No AccessKit issue or pull request covers it as of 2026-12-09; proposing it is the maintainer's
decision.

## When it goes

With the first release of `accesskit_atspi_common` that maps both the expanded state and
has-popup, emits the focus before the window activation, reports the expanded state with the
focus and maps a scroll view to a scroll pane: remove this directory, both `[patch.crates-io]` entries, the root workspace's
`exclude` entry and `GALLERY_PATCH` in `scripts/verify.py`, and update the lockfiles with cargo.

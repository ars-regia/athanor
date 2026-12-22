---
paths:
  - "forge/specs/athanor-shelld/**"
  - "forge/specs/athanor-bar/**"
  - "forge/specs/athanor-dock/**"
  - "forge/specs/athanor-launcher/**"
  - "forge/specs/athanor-layout-chooser/**"
  - "forge/specs/athanor-greeter-ui/**"
  - "forge/specs/athanor-control-center/**"
  - "forge/specs/athanor-desktop-ui/**"
  - "forge/specs/athanor-calmo/**"
  - "forge/specs/athanor-xdg-desktop-portal-athanor/**"
  - "system/athanor-sulphur-client/**"
  - "system/athanor-layout/**"
  - "system/athanor-style/**"
  - "system/athanor-portal/**"
  - "system/athanor-controls/**"
  - "system/athanor-preview/**"
  - "system/athanor-preview-render/**"
  - "system/athanor-apps/**"
  - "system/athanor-sal/**"
  - "system/athanor-wallpaper/**"
  - "system/athanor-idle/**"
  - "forge/specs/athanor-library/**"
  - "forge/specs/athanor-lock/**"
  - "forge/specs/athanor-osd/**"
  - "forge/specs/athanor-overview/**"
  - "forge/specs/athanor-polkit-agent/**"
  - "forge/specs/athanor-settings/**"
  - "forge/specs/athanor-switcher/**"
---

# Shell and COSMIC

- Keep the application's root `Rc` alive for its whole lifetime; never poll instead. Why: a dropped root kills every weak-ref callback, which looks like timers and monitors that never fire.
- Reconfigure layer surfaces in place. Why: cosmic-comp drops the client that destroys a surface of a departed output, or destroys and recreates or unmaps and remaps one.
- Generate COSMIC protocol bindings from the vendored XML. Why: `cosmic-client-toolkit` and `cosmic-protocols` on crates.io are GPL-3.0-only.
- Open the COSMIC launcher and app library with `ActivateAction` and `{"Input":{"input":null}}`, not `Activate`. Why: `Activate` toggles, and the launcher ignores it for its first 100 ms.
- Pass session variables through PAM or the session script, never `Environment=` on greetd.service. Why: greetd starts the session with the PAM environment only.
- Write invisible bidirectional characters as `\u` escapes in source. Why: a literal U+202E is lost through tooling.

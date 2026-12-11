# Release notes

## 0.5.12

### New

- **Proton Mail: read attachments.** Lumo can now see which attachments a message has (name, type and approximate size) and open one when you ask. Attachments over 5 MB can't be opened.
- **Proton Mail: send from any of your addresses.** Lumo can send from any address of the Proton account signed in to Bridge. Name the address in your conversation; by default, the Bridge login address is used.
- **Chrome DevTools: other browsers.** You can now connect Brave, Microsoft Edge, Chromium or Vivaldi as well as Chrome. Lumo detects the ones installed on your computer on a best-effort basis. Note that Chrome DevTools MCP officially supports only Chrome.
- **Chrome DevTools: new options.** "Run in background" lets Lumo use the browser without opening a window. "Basic tools only" limits Lumo to opening pages, running JavaScript and taking screenshots.

### Changed

- **Spell checking is off.** Text fields no longer show spelling underlines.
- **Windows: no form autofill.** Text fields no longer show suggestions from previously typed entries.
- **Launch at login opens in the background.** When Lumo starts with your computer, it opens in the tray and doesn't show its window.
- **Windows: tray icon clicks.** Left-click the tray icon to open Lumo, and right-click to open its menu, like other Windows apps.

### Fixed

- **Windows: sign-in browser opens more reliably.** On some computers the sign-in page didn't open in your browser. Lumo now opens it a different way, and tells you on the sign-in screen if the browser still can't be opened.
- **Proton Mail: clearer error when sign-in to Bridge fails.** A wrong Bridge password is now reported as a connection problem, not as "Bridge rejected the email".
- **Linux: undo and redo.** Ctrl+Z and Ctrl+Y work again in text fields.
- **Linux: drag and drop, and pasting files.** You can drop files onto Lumo or paste them. Previously, WebKitGTK kept them from reaching Lumo.

/**
 * Lumo desktop: replay files the shell read natively as the page event that carried them.
 *
 * WebKitGTK withholds dropped and pasted files from pages (see src-tauri/src/file_handoff.rs),
 * so the web app's own handlers receive them through a synthetic event instead.
 */
import { logWarn } from '../shared/logger';
import { tauriInvoke } from '../shared/tauri';

(function () {
  if (window.top !== window) return;

  /** How long a drop waits for the page to put its drop target under the pointer. */
  const DROP_TARGET_WAIT_MS = 1000;

  async function take({ id, name, type }: HandedOffFile): Promise<File> {
    const base64 = await tauriInvoke<string>('take_handed_off_file', { id });
    return new File([Uint8Array.from(atob(base64), (char) => char.charCodeAt(0))], name, { type });
  }

  window.__lumoFileHandoff = async (handoff) => {
    const dataTransfer = new DataTransfer();
    for (const result of await Promise.allSettled(handoff.files.map(take))) {
      if (result.status === 'fulfilled') dataTransfer.items.add(result.value);
      else logWarn('[Lumo files] could not read a handed-off file', result.reason);
    }
    if (!dataTransfer.files.length) return;

    if (handoff.kind === 'paste') {
      (document.activeElement ?? document.body).dispatchEvent(
        new ClipboardEvent('paste', { bubbles: true, cancelable: true, composed: true, clipboardData: dataTransfer })
      );
      return;
    }
    const under = () => document.elementFromPoint(handoff.x, handoff.y) ?? document.body;
    const fire = (type: string) =>
      under().dispatchEvent(
        new DragEvent(type, {
          bubbles: true,
          cancelable: true,
          composed: true,
          clientX: handoff.x,
          clientY: handoff.y,
          dataTransfer,
        })
      );
    const entered = under();
    fire('dragenter');
    fire('dragover');
    // The web app renders its drop target in response to dragenter, some time later.
    await new Promise<void>((resolve) => {
      const done = () => {
        observer.disconnect();
        clearTimeout(timer);
        resolve();
      };
      const observer = new MutationObserver(() => {
        if (under() !== entered) done();
      });
      observer.observe(document.documentElement, { childList: true, subtree: true });
      const timer = setTimeout(done, DROP_TARGET_WAIT_MS);
    });
    fire('drop');
  };
})();

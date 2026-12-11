/**
 * Lumo desktop: turn spell checking off in every webview.
 *
 * WebView2 and WKWebView have no setting for it, so the `spellcheck` attribute is the only
 * control all three engines honour. Pages, including the hosted web app's composer, set
 * `spellcheck="true"` on their own fields, so every editable element is overridden as it
 * appears and whenever the page sets the attribute again.
 */
(function () {
  const EDITABLE = 'input, textarea, [contenteditable]';

  const disable = (element: Element) => {
    if (element.matches(EDITABLE) && element.getAttribute('spellcheck') !== 'false') {
      element.setAttribute('spellcheck', 'false');
    }
  };

  new MutationObserver((records) => {
    for (const record of records) {
      if (record.type === 'attributes') {
        disable(record.target as Element);
        continue;
      }
      record.addedNodes.forEach((node) => {
        if (!(node instanceof Element)) return;
        disable(node);
        node.querySelectorAll(EDITABLE).forEach(disable);
      });
    }
  }).observe(document, {
    childList: true,
    subtree: true,
    attributes: true,
    attributeFilter: ['spellcheck', 'contenteditable'],
  });
})();

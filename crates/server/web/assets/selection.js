// Select All, or a drag past the end, takes the whole page: the draft in the message box,
// and the conversation together with the open file. A native app selects in the part that
// you read. No style can do this, because browsers ignore `user-select` on a text field.

const isField = (node) => node instanceof Element && node.matches("input, textarea");

function canSelect({ parentElement: holder }) {
  const style = getComputedStyle(holder);
  return (style.userSelect || style.webkitUserSelect) !== "none" && holder.getClientRects().length > 0;
}

/** The first or the last text that a person can select. A selection that ends at the edge of
    the part itself is drawn on to the next text, which is the draft in the message box. */
function edgeText(part, last) {
  const texts = document.createTreeWalker(part, NodeFilter.SHOW_TEXT);
  const step = last ? () => texts.previousNode() : () => texts.nextNode();
  if (last) while (texts.lastChild());
  let text = last && texts.currentNode !== part ? texts.currentNode : step();
  while (text && !(text.data.trim() && canSelect(text))) text = step();
  return text;
}

/** `panel` covers the conversation when it is modal. `readers` are the parts of it with text. */
export function keepSelectionInside({ chat, panel, readers }) {
  const parts = [chat, ...readers];
  const partOf = (node) => parts.find((part) => part.contains(node));
  let inPanel = false;

  function partInUse() {
    const covered = panel.getAttribute("aria-modal") === "true";
    if (panel.hidden || !(inPanel || covered)) return chat;
    return readers.find((part) => part.getClientRects().length) || (covered ? null : chat);
  }

  function selectPart(selection, used) {
    const first = used && edgeText(used, false);
    if (!first) return selection.removeAllRanges();
    const last = edgeText(used, true);
    return selection.setBaseAndExtent(first, 0, last, last.length);
  }

  // Chrome keeps the highlight of a text field on the screen after the selection leaves it,
  // so replace Select All before it starts.
  function start(event) {
    if (event.target !== document.body && event.target !== document.documentElement) return;
    if (document.querySelector("dialog[open]")) return;
    event.preventDefault();
    selectPart(getSelection(), partInUse());
  }

  function keep() {
    const selection = getSelection();
    if (selection.isCollapsed || isField(document.activeElement) || document.querySelector("dialog[open]")) return;
    const { anchorNode, anchorOffset, focusNode } = selection;
    const part = partOf(anchorNode);
    if (part?.contains(focusNode)) return;
    // Errors and short messages outside the parts can still be selected on their own.
    const shared = selection.getRangeAt(0).commonAncestorContainer;
    if (!part && !parts.some((one) => shared.contains(one))) return;
    const used = partInUse();
    // Select All starts at the first text of the page, so a start elsewhere is not a drag.
    if (part !== used) return selectPart(selection, used);
    const after = used.compareDocumentPosition(focusNode) & Node.DOCUMENT_POSITION_FOLLOWING;
    const edge = edgeText(used, Boolean(after));
    selection.setBaseAndExtent(anchorNode, anchorOffset, edge, after ? edge.length : 0);
  }

  const note = (event) => { inPanel = panel.contains(event.target); };
  document.addEventListener("pointerdown", note, true);
  document.addEventListener("focusin", note, true);
  document.addEventListener("selectstart", start);
  document.addEventListener("selectionchange", keep);
}

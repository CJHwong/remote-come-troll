// The same gallery serves draft, pending and transcript attachments. Snapshot
// the sources on open so a transcript refresh can't change what is being read.
import { t } from "./i18n.js";
const dialog = document.querySelector("#image-dialog");
const stage = document.querySelector("#image-stage");
const full = document.querySelector("#image-full");
const zoom = document.querySelector("#image-zoom");
const details = document.querySelector("#image-details");
let images = [];
let current = 0;
let touch = null;

export function releasePreview(url) {
  // A send can finish while the gallery is still open on a local blob.
  if (dialog.open && images.some(image => image.src === url)) {
    dialog.addEventListener("close", () => URL.revokeObjectURL(url), { once: true });
  } else {
    URL.revokeObjectURL(url);
  }
}

function fit() {
  full.removeAttribute("width");
  dialog.classList.remove("zoomed");
  zoom.setAttribute("aria-label", t("Zoom in"));
}

function toggleZoom(event) {
  if (dialog.classList.contains("zoomed")) return fit();
  if (!full.naturalWidth) return;
  const rect = full.getBoundingClientRect();
  const x = event.target === full ? (event.clientX - rect.left) / rect.width : 0.5;
  const y = event.target === full ? (event.clientY - rect.top) / rect.height : 0.5;
  full.width = Math.max(full.naturalWidth, Math.round(rect.width * 2));
  dialog.classList.add("zoomed");
  zoom.setAttribute("aria-label", t("Fit image"));
  stage.scrollLeft = full.width * x - stage.clientWidth / 2;
  stage.scrollTop = full.height * y - stage.clientHeight / 2;
}

function show(index) {
  current = (index + images.length) % images.length;
  const image = images[current];
  fit();
  full.alt = t("Image {index}", { index: current + 1 });
  full.src = image.src;
  details.textContent = "";
  document.querySelector("#image-navigation").hidden = images.length === 1;
  document.querySelector("#image-position").textContent = (current + 1) + " / " + images.length;
}

document.addEventListener("click", event => {
  const button = event.target.closest(".image-preview, .image-ref");
  if (!button) return;
  const group = button.closest(".turn.user, #attachments");
  images = Array.from(group.querySelectorAll(".image-preview img"));
  const index = button.dataset.index === undefined
    ? images.indexOf(button.querySelector("img")) : Number(button.dataset.index);
  if (!images[index]) return;
  show(index);
  dialog.showModal();
  // The phone shell delegates Back to WebView if there is a history entry.
  if (document.documentElement.classList.contains("phone-app") && !history.state?.rctImage) {
    history.pushState({ ...history.state, rctImage: true }, "");
  }
});
document.querySelector("#image-close").onclick = () => dialog.close();
document.querySelector("#image-previous").onclick = () => show(current - 1);
document.querySelector("#image-next").onclick = () => show(current + 1);
zoom.onclick = toggleZoom;
full.onclick = toggleZoom;
full.onload = () => {
  const size = images[current]?.dataset.size;
  details.textContent = full.naturalWidth + " × " + full.naturalHeight + (size ? "\n" + size : "");
};
stage.onclick = event => { if (event.target === stage) dialog.close(); };
dialog.addEventListener("keydown", event => {
  event.stopPropagation();
  if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
  if (dialog.classList.contains("zoomed") || images.length < 2) return;
  event.preventDefault();
  show(current + (event.key === "ArrowLeft" ? -1 : 1));
});
stage.addEventListener("touchstart", event => {
  touch = event.touches.length === 1 && !dialog.classList.contains("zoomed") ? event.touches[0] : null;
}, { passive: true });
stage.addEventListener("touchend", event => {
  if (!touch || images.length < 2) return;
  const end = event.changedTouches[0];
  const dx = end.clientX - touch.clientX;
  if (Math.abs(dx) > 48 && Math.abs(dx) > Math.abs(end.clientY - touch.clientY) * 1.5) {
    show(current + (dx < 0 ? 1 : -1));
  }
  touch = null;
});
window.addEventListener("popstate", () => {
  if (dialog.open && !history.state?.rctImage) dialog.close();
});
dialog.addEventListener("close", () => {
  if (dialog.open) return;
  if (history.state?.rctImage) history.back();
  images = [];
  touch = null;
  full.removeAttribute("src");
});

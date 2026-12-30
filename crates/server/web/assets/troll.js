// The troll from the app icon, in the same shapes. He shows up where there is something
// to say: he sleeps while no agent needs you, and he holds the question panel.
const SVG = "http://www.w3.org/2000/svg";

const HEAD = `<path fill="#101D16" d="M147 304c43-13 105-7 162 16 24-65 72-103 132-119l-7-34c40 1 71 15 96 35 20-14 44-21 74-20l-7 34c58 18 99 59 118 104 55-28 110-42 162-36-10 103-67 173-153 184-14 80-88 152-212 152S314 548 300 470C222 465 158 394 147 304Z"/>
<path fill="#849F5F" d="M340 361c-54-33-114-44-164-38 21 68 70 112 135 117Zm342 0c53-35 107-52 163-54-19 73-67 119-132 131Z"/><path fill="#4E6D48" d="M218 352c31 4 63 15 93 34l-5 23c-35-6-65-27-88-57Zm586-12c-30 6-61 20-91 40l5 26c37-11 65-35 86-66Z"/>
<path fill="#A3BA73" d="M316 385c0-76 55-137 143-158l-10-43c30 8 56 23 77 43 17-15 36-25 59-29l-9 40c81 19 132 76 132 147v42c0 107-79 173-196 173s-196-66-196-173Z"/><path fill="#829C5C" d="M316 398c13 78 68 148 196 148 101 0 164-48 196-121v2c0 107-79 173-196 173s-196-66-196-173Z"/><path fill="#D1DCA0" fill-opacity=".58" d="M362 335c22-48 73-80 142-84-39 16-67 33-86 54-23 5-42 15-56 30Z"/>
<path fill="#BED091" d="M478 413c7-21 20-32 38-32 16 0 27 11 32 28l11 26c-11 13-28 19-47 19-24 0-41-9-48-22Z"/><path fill="#35482D" d="M480 435c17 7 46 8 66-1-4 15-17 23-34 23-16 0-28-7-32-22Z"/>`;
const FACES = {
  awake: `<g class="eyes"><path fill="#19271A" d="M350 402c19-44 66-56 112-30l-7 20-29-4c2 16-9 31-26 31-14 0-25-9-28-21Zm204-29c38-33 88-39 119-10l-19 9c-2 19-14 34-34 34-15 0-26-10-30-21l-29 9Z"/></g><path fill="#19271A" d="M407 469c49 28 133 33 211-10 9 42-38 80-107 80-51 0-91-22-104-70Z"/><path fill="#FFF0CD" d="M570 507c3-14 8-29 16-42 7 9 12 19 14 29-9 6-19 10-30 13Z"/>`,
  asleep: `<g fill="none" stroke="#19271A" stroke-width="17" stroke-linecap="round"><path d="M354 396q52 34 104 2M560 396q52 32 106-6"/><path d="M462 500q52 24 104-4"/></g><path fill="#FFF0CD" d="M534 508l12-30 14 26Z"/>`,
  stuck: `<g fill="none" stroke="#19271A" stroke-width="19" stroke-linecap="round"><path d="M372 366l64 48M436 366l-64 48M584 362l64 48M648 362l-64 48"/><path d="M430 512q40-34 80-6t84-10"/></g>`,
};
const PAD = `<path fill="#FFF2D4" stroke="#101D16" stroke-width="26" stroke-linejoin="round" d="M372 565c43 0 67 23 100 23h80c33 0 57-23 100-23 52 0 88 29 105 77l35 108c14 45-10 73-44 73-42 0-75-42-111-70-12-9-25-14-40-14H427c-15 0-28 5-40 14-36 28-69 70-111 70-34 0-58-28-44-73l35-108c17-48 53-77 105-77Z"/><path fill="#293D2D" d="M382 608h27q9 0 9 9v24h24q9 0 9 9v27q0 9-9 9h-24v24q0 9-9 9h-27q-9 0-9-9v-24h-24q-9 0-9-9v-27q0-9 9-9h24v-24q0-9 9-9Z"/><circle class="press" cx="612" cy="636" r="30" fill="#2d5a34"/><circle class="press late" cx="684" cy="690" r="30" fill="#bc5a24"/>`;
const HAND = `<g fill="#ADC981" stroke="#101D16" stroke-width="14"><rect x="12" y="8" width="40" height="66" rx="20"/><rect x="54" y="8" width="40" height="66" rx="20"/><rect x="96" y="8" width="40" height="66" rx="20"/></g>`;
const BODY = `
<path fill="#FFF2D4" stroke="#101D16" stroke-width="22" stroke-linejoin="round" d="M372 565c43 0 67 23 100 23h80c33 0 57-23 100-23 52 0 88 29 105 77l35 108c14 45-10 73-44 73-42 0-75-42-111-70-12-9-25-14-40-14H427c-15 0-28 5-40 14-36 28-69 70-111 70-34 0-58-28-44-73l35-108c17-48 53-77 105-77Z"/>
<path fill="#293D2D" d="M382 608h27q9 0 9 9v24h24q9 0 9 9v27q0 9-9 9h-24v24q0 9-9 9h-27q-9 0-9-9v-24h-24q-9 0-9-9v-27q0-9 9-9h24v-24q0-9 9-9Z"/>
<circle cx="620" cy="643" r="22" fill="#293D2D"/>
<circle cx="673" cy="681" r="24" fill="#925024"/>
<g class="troll-hand left"><path fill="#ADC981" stroke="#101D16" stroke-width="18" stroke-linejoin="round" d="M256 657c24 1 46 15 51 33 5 16-7 30-26 30h-20c-2 22-12 45-33 45-23 0-32-23-29-49 3-32 25-61 57-59Z"/></g>
<g class="troll-hand right"><path fill="#ADC981" stroke="#101D16" stroke-width="18" stroke-linejoin="round" d="M768 657c-24 1-46 15-51 33-5 16 7 30 26 30h20c2 22 12 45 33 45 23 0 32-23 29-49-3-32-25-61-57-59Z"/></g>`;

function drawing(viewBox, shapes) {
  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("viewBox", viewBox);
  svg.innerHTML = shapes;
  return svg;
}

function piece(className, ...children) {
  const node = document.createElement("span");
  node.className = className;
  node.setAttribute("aria-hidden", "true");
  node.append(...children);
  return node;
}

export const face = (mood) => piece("troll-face", drawing("130 150 764 480", HEAD + FACES[mood]));
/** The whole troll, with his shell and both hands, for places where he climbs into view. */
export const figure = (mood) => piece("troll-figure", drawing("130 150 764 740", HEAD + FACES[mood] + BODY));
export const gamePad = () => piece("game-pad", drawing("215 545 594 295", PAD));

/** He holds on to the top edge of what he is placed on. A poke makes him flinch. */
export function peek(mood) {
  const hand = () => drawing("0 0 150 82", HAND);
  const node = piece(
    "peek",
    piece("behind", drawing("130 150 764 400", HEAD + FACES[mood])),
    piece("hand", hand()),
    piece("hand right", hand()),
  );
  node.dataset.mood = mood;
  node.addEventListener("click", () => {
    node.classList.remove("poked");
    requestAnimationFrame(() => node.classList.add("poked"));
  });
  return node;
}

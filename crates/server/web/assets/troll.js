// The troll from the app icon, in the same shapes. He shows up where there is something
// to say: he sleeps while no agent needs you, he holds the question panel, and he digs
// his way out of the cave while an agent works.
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
// His body, in the small units of the working scene. The head covers his shoulders.
const TORSO = `<path class="skin" d="M41 37C34 37 32.500 43 30.500 49C27 55 26 63 32 67H50C56 63 55 55 51.500 49C49.500 43 48 37 41 37Z"/>
<path fill="#D1DCA0" d="M41.500 47C36.500 47 33.500 51.500 33.500 56.500C33.500 61 36.500 64 41.500 64S49.500 61 49.500 56.500C49.500 51.500 46.500 47 41.500 47Z"/>
<path class="foot" d="M37.500 70.800H27C25 70.800 24.500 68.600 26 67.500C28 66 30 65 33 65C36.500 65 38.500 67 38.500 69.500ZM44.500 70.800H55C57 70.800 57.500 68.600 56 67.500C54 66 52 65 49 65C45.500 65 43.500 67 43.500 69.500Z"/>
<path class="toes" d="M28.300 70.400V68.800M31.200 70.400V68.500M53.700 70.400V68.800M50.800 70.400V68.500"/>
<path class="shorts" d="M28.600 58.500C33 61.800 49 61.800 53.400 58.500C55 62.500 54 66 52.500 68H44L41 64.500 38 68H29.500C28 66 27 62.500 28.600 58.500Z"/>
<path class="stitch" d="M46 63.200 49.500 62.600 50 65.500 46.700 66Z"/>`;
// One swing takes a sixth of the round. Each hit opens the wall further, up to the daylight.
const MINE = `<path class="wall" d="M120 72V3L108 1 98 6 91 16 88 30 90 44 85 56 87 72Z"/>
<path class="wall-light" d="M108 1 98 6 91 16 88 30 95 24 100 12Z"/>
<path class="crack" d="M89 37 98 33 103 24M98 33 107 40 110 50M98 33 94 50"/>
<g class="gap"><path class="gap-1" d="M90 42 91 35 97 33 101 39 97 45Z"/><path class="gap-2" d="M90 46 88 38 94 32 101 26 110 31 112 42 107 52 97 55Z"/><path class="gap-3" d="M89 46 86 38 92 31 94 18 103 15 112 17 120 13V66L108 62 97 64 92 56Z"/></g>
<path class="floor" d="M2 71H88"/>
<g class="miner">${TORSO}
<g transform="translate(3.500 1) scale(.098) translate(-130 -170)">${HEAD}${FACES.awake}</g>
<g class="swing"><path class="handle" d="M52 46.300H84V49.700H52Z"/><path class="pick" d="M78 31C85.500 36 88.500 42 88.500 48S85.500 60 78 65C81.500 58 82.500 53 82.500 48S81.500 38 78 31Z"/>
<path class="limb-edge" d="M48 46.500Q56 54.500 66.500 49"/><path class="limb" d="M48 46.500Q56 54.500 66.500 49"/><path class="fist" d="M63.500 48C63.500 44.800 65.500 43.600 68 43.600S72.500 45 72.500 48 70.500 52.400 68 52.400 63.500 51.200 63.500 48Z"/><path class="toes" d="M66.800 45.600V47.400M69.600 45.600V47.400"/></g>
<g class="reach"><path class="limb-edge" d="M34 46.500Q43 57.500 56.500 49"/><path class="limb" d="M34 46.500Q43 57.500 56.500 49"/><path class="fist" d="M53.500 48C53.500 44.800 55.500 43.600 58 43.600S62.500 45 62.500 48 60.500 52.400 58 52.400 53.500 51.200 53.500 48Z"/><path class="toes" d="M56.800 45.600V47.400M59.600 45.600V47.400"/></g></g>
<path class="chip c1" d="M84 38l5-3 3 5-5 3Z"/>
<path class="chip c2" d="M84 38l5-3 3 5-5 3Z"/>
<path class="chip c3" d="M84 38l5-3 3 5-5 3Z"/>`;
const HAND = `<g fill="#ADC981" stroke="#101D16" stroke-width="14"><rect x="12" y="8" width="40" height="66" rx="20"/><rect x="54" y="8" width="40" height="66" rx="20"/><rect x="96" y="8" width="40" height="66" rx="20"/></g>`;
const BODY = `<g transform="translate(94 160) scale(10.2)">${TORSO}</g>`;
const ARMS = `<path class="arm-edge" d="M430 640Q330 740 250 674M594 640Q694 740 774 674"/><path class="arm" d="M430 640Q330 740 250 674M594 640Q694 740 774 674"/>
<g class="troll-hand left"><path fill="#ADC981" stroke="#101D16" stroke-width="18" stroke-linejoin="round" d="M216 634c24 1 46 15 51 33 5 16-7 30-26 30h-20c-2 22-12 45-33 45-23 0-32-23-29-49 3-32 25-61 57-59Z"/></g>
<g class="troll-hand right"><path fill="#ADC981" stroke="#101D16" stroke-width="18" stroke-linejoin="round" d="M808 634c-24 1-46 15-51 33-5 16 7 30 26 30h20c2 22 12 45 33 45 23 0 32-23 29-49-3-32-25-61-57-59Z"/></g>`;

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
/** The whole troll, with both hands, for places where he climbs into view. */
export const figure = (mood) => piece("troll-figure", drawing("130 150 764 740", BODY + HEAD + FACES[mood] + ARMS));
export const miner = () => piece("mine", drawing("0 0 120 72", MINE));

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

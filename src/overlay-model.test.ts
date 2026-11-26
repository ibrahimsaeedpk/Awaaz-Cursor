import {
  getDimCutout,
  getLanguageAttributes,
  getPointerPosition,
  localMonitorRect,
  normalizeCaptionSize,
  physicalPointToLocal,
  physicalRectToLocal,
  placeCaption,
  placeStatusBubble,
  rectsOverlap,
  type OverlayMonitor,
  type Rect,
  type Size,
} from "./overlay-model.ts";

function assert(condition: unknown, message: string): asserts condition {
  if (!condition) {
    throw new Error(message);
  }
}

function close(actual: number, expected: number, message: string): void {
  assert(Math.abs(actual - expected) < 0.000001, `${message}: ${actual} !== ${expected}`);
}

function assertOnScreen(rect: Rect, viewport: Rect): void {
  assert(rect.left >= 0, `left is outside viewport: ${rect.left}`);
  assert(rect.top >= 0, `top is outside viewport: ${rect.top}`);
  assert(rect.left + rect.width <= viewport.width + 0.000001, "right edge is outside viewport");
  assert(rect.top + rect.height <= viewport.height + 0.000001, "bottom edge is outside viewport");
}

const mixedDpiMonitor: OverlayMonitor = {
  left: -2560,
  top: -720,
  width: 3840,
  height: 2160,
  scale: 1.5,
};

const cursor = physicalPointToLocal(mixedDpiMonitor, [-2000, -200]);
close(cursor.x, 560 / 1.5, "negative-origin cursor x");
close(cursor.y, 520 / 1.5, "negative-origin cursor y");

const target = physicalRectToLocal(mixedDpiMonitor, [-2200, -500, 300, 150]);
close(target.left, 360 / 1.5, "negative-origin target left");
close(target.top, 220 / 1.5, "negative-origin target top");
close(target.width, 200, "mixed-DPI target width");
close(target.height, 100, "mixed-DPI target height");

const viewport = localMonitorRect(mixedDpiMonitor);
close(viewport.width, 2560, "local monitor width");
close(viewport.height, 1440, "local monitor height");

const placementViewport: Rect = { left: 0, top: 0, width: 1000, height: 600 };
const edgeTargets: Rect[] = [
  { left: 0, top: 0, width: 180, height: 120 },
  { left: 820, top: 0, width: 180, height: 120 },
  { left: 0, top: 480, width: 180, height: 120 },
  { left: 820, top: 480, width: 180, height: 120 },
  { left: 410, top: 240, width: 180, height: 120 },
  { left: 0, top: 260, width: 40, height: 80 },
  { left: 960, top: 260, width: 40, height: 80 },
];
const captionSizes: Size[] = [
  { width: 320, height: 96 },
  { width: 360, height: 180 },
  { width: 220, height: 72 },
];

for (const edgeTarget of edgeTargets) {
  for (const size of captionSizes) {
    const placement = placeCaption(placementViewport, edgeTarget, { x: 500, y: 300 }, size);
    if (placement !== null) {
      assertOnScreen(placement, placementViewport);
      assert(!rectsOverlap(placement, edgeTarget), "caption overlaps an edge target");
    }
  }
}

const centered = placeCaption(
  placementViewport,
  { left: 410, top: 240, width: 180, height: 120 },
  { x: 500, y: 300 },
  { width: 300, height: 100 },
);
assert(centered?.side === "right", "equal left/right room should prefer the right side");
assert(centered !== null && centered.left >= 612, "caption should clear the padded target and gap");

const topRight = placeCaption(
  placementViewport,
  { left: 820, top: 0, width: 180, height: 120 },
  { x: 900, y: 60 },
  { width: 300, height: 100 },
);
assert(topRight?.side === "left", "a target at the right edge should place the caption on the left");

const fullTarget = placeCaption(
  placementViewport,
  { left: 0, top: 0, width: 1000, height: 600 },
  { x: 500, y: 300 },
  { width: 300, height: 100 },
);
assert(fullTarget === null, "a caption must be hidden rather than overlap a full-screen target");

const noTarget = placeCaption(
  { left: 0, top: 0, width: 320, height: 240 },
  null,
  { x: 310, y: 230 },
  { width: 280, height: 100 },
);
assert(noTarget !== null, "a targetless caption should have a placement");
assertOnScreen(noTarget, { left: 0, top: 0, width: 320, height: 240 });

const dimCutout = getDimCutout(target, true);
assert(dimCutout !== null, "dim should produce a cutout");
assertOnScreen(
  dimCutout,
  { left: -6, top: -6, width: viewport.width + 12, height: viewport.height + 12 },
);
close(dimCutout.left, target.left - 6, "dim cutout padding");
close(dimCutout.width, target.width + 12, "dim cutout width");
assert(getDimCutout(target, false) === null, "disabled dim should not produce a cutout");
assert(getDimCutout(null, true) === null, "dim without a target should not produce a cutout");

const pointer = getPointerPosition(
  placementViewport,
  { x: 10, y: 10 },
  { left: 400, top: 200, width: 200, height: 100 },
);
close(pointer.x, 500, "pointer target center x");
close(pointer.y, 250, "pointer target center y");
const edgePointer = getPointerPosition(placementViewport, { x: 0, y: 0 }, null);
close(edgePointer.x, 20, "pointer should stay on-screen at the left edge");
close(edgePointer.y, 20, "pointer should stay on-screen at the top edge");

const bubble = placeStatusBubble(
  { left: 0, top: 0, width: 320, height: 240 },
  { x: 310, y: 230 },
  { width: 250, height: 48 },
);
assert(bubble !== null, "status bubble should have a placement");
assertOnScreen(bubble, { left: 0, top: 0, width: 320, height: 240 });

assert(normalizeCaptionSize(12) === 18, "caption size minimum");
assert(normalizeCaptionSize(22) === 22, "caption size within range");
assert(normalizeCaptionSize(40) === 28, "caption size maximum");
assert(getLanguageAttributes("urdu").dir === "rtl", "Urdu should be RTL");
assert(getLanguageAttributes("urdu").lang === "ur", "Urdu language tag");
assert(getLanguageAttributes("english").dir === "ltr", "English should be LTR");
assert(getLanguageAttributes("romanurdu").lang === "ur-Latn", "Roman Urdu language tag");
assert(!rectsOverlap(
  { left: 0, top: 0, width: 20, height: 20 },
  { left: 20, top: 0, width: 20, height: 20 },
), "touching rectangles should not overlap");

console.log("overlay-model: all tests passed");

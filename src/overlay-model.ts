import type { Language } from "./types";

export type OverlayPhase =
  | "idle"
  | "listening"
  | "thinking"
  | "guiding"
  | "waiting"
  | "done"
  | "error"
  | "cancelled";

export interface OverlayMonitor {
  left: number;
  top: number;
  width: number;
  height: number;
  scale: number;
}

export interface OverlayState {
  visible: boolean;
  phase: OverlayPhase;
  monitor: OverlayMonitor;
  cursor: [number, number];
  target: [number, number, number, number] | null;
  caption: string;
  language: Language;
  step: number;
  totalSteps: number;
  dim: boolean;
  captionSize: number;
}

export interface Point {
  x: number;
  y: number;
}

export interface Size {
  width: number;
  height: number;
}

export interface Rect {
  left: number;
  top: number;
  width: number;
  height: number;
}

export type CaptionSide = "right" | "left" | "bottom" | "top" | "cursor";

export interface CaptionPlacement extends Rect {
  side: CaptionSide;
}

export interface CaptionPlacementOptions {
  margin?: number;
  gap?: number;
  targetPadding?: number;
}

export const CAPTION_MARGIN = 16;
export const CAPTION_MAX_WIDTH = 360;
export const TARGET_PADDING = 6;
export const POINTER_SIZE = 40;
export const STATUS_OFFSET = 24;
export const STATUS_MARGIN = 12;
export const STATUS_MAX_WIDTH = 260;

export function clamp(value: number, minimum: number, maximum: number): number {
  return Math.min(Math.max(value, minimum), maximum);
}

export function normalizeCaptionSize(value: number): number {
  return clamp(Number.isFinite(value) ? value : 18, 18, 28);
}

function monitorScale(monitor: OverlayMonitor): number {
  return Number.isFinite(monitor.scale) && monitor.scale > 0 ? monitor.scale : 1;
}

export function physicalPointToLocal(
  monitor: OverlayMonitor,
  point: readonly [number, number],
): Point {
  const scale = monitorScale(monitor);
  return {
    x: (point[0] - monitor.left) / scale,
    y: (point[1] - monitor.top) / scale,
  };
}

export function physicalRectToLocal(
  monitor: OverlayMonitor,
  rect: readonly [number, number, number, number],
): Rect {
  const scale = monitorScale(monitor);
  const origin = physicalPointToLocal(monitor, [rect[0], rect[1]]);
  return {
    left: origin.x,
    top: origin.y,
    width: Math.max(0, rect[2]) / scale,
    height: Math.max(0, rect[3]) / scale,
  };
}

export function localMonitorRect(monitor: OverlayMonitor): Rect {
  const scale = monitorScale(monitor);
  return {
    left: 0,
    top: 0,
    width: Math.max(0, monitor.width) / scale,
    height: Math.max(0, monitor.height) / scale,
  };
}

export function clampRect(rect: Rect, viewport: Rect): Rect {
  const width = Math.min(Math.max(0, rect.width), Math.max(0, viewport.width));
  const height = Math.min(Math.max(0, rect.height), Math.max(0, viewport.height));
  return {
    left: clamp(rect.left, 0, Math.max(0, viewport.width - width)),
    top: clamp(rect.top, 0, Math.max(0, viewport.height - height)),
    width,
    height,
  };
}

export function expandRect(rect: Rect, padding: number): Rect {
  const amount = Math.max(0, padding);
  return {
    left: rect.left - amount,
    top: rect.top - amount,
    width: rect.width + amount * 2,
    height: rect.height + amount * 2,
  };
}

export function getHighlightRect(target: Rect | null, padding = TARGET_PADDING): Rect | null {
  return target === null ? null : expandRect(target, padding);
}

export function getDimCutout(
  target: Rect | null,
  dim: boolean,
  padding = TARGET_PADDING,
): Rect | null {
  return dim ? getHighlightRect(target, padding) : null;
}

export function rectsOverlap(first: Rect, second: Rect): boolean {
  return (
    first.left < second.left + second.width &&
    first.left + first.width > second.left &&
    first.top < second.top + second.height &&
    first.top + first.height > second.top
  );
}

export function getPointerPosition(
  viewport: Rect,
  cursor: Point,
  target: Rect | null,
  size = POINTER_SIZE,
): Point {
  const anchor =
    target === null
      ? cursor
      : { x: target.left + target.width / 2, y: target.top + target.height / 2 };
  const half = Math.max(0, size) / 2;
  return {
    x:
      viewport.width >= size
        ? clamp(anchor.x, half, viewport.width - half)
        : viewport.width / 2,
    y:
      viewport.height >= size
        ? clamp(anchor.y, half, viewport.height - half)
        : viewport.height / 2,
  };
}

export function placeCaption(
  viewport: Rect,
  target: Rect | null,
  cursor: Point,
  size: Size,
  options: CaptionPlacementOptions = {},
): CaptionPlacement | null {
  const margin = Math.max(0, options.margin ?? CAPTION_MARGIN);
  const gap = Math.max(0, options.gap ?? 16);
  const targetPadding = Math.max(0, options.targetPadding ?? TARGET_PADDING);
  const availableWidth = viewport.width - margin * 2;
  const availableHeight = viewport.height - margin * 2;
  const width = Math.min(Math.max(0, size.width), availableWidth);
  const height = Math.max(0, size.height);

  if (availableWidth <= 0 || availableHeight <= 0 || width <= 0 || height <= 0) {
    return null;
  }
  if (height > availableHeight) {
    return null;
  }

  if (target === null) {
    const below = cursor.y + 28;
    const above = cursor.y - height - 28;
    const preferredTop = below + height <= viewport.height - margin ? below : above;
    return {
      left: clamp(cursor.x - width / 2, margin, viewport.width - margin - width),
      top: clamp(preferredTop, margin, viewport.height - margin - height),
      width,
      height,
      side: "cursor",
    };
  }

  const visibleTarget = clampRect(target, viewport);
  const obstacle = clampRect(expandRect(visibleTarget, targetPadding), viewport);
  const right = obstacle.left + obstacle.width;
  const bottom = obstacle.top + obstacle.height;
  const centerX = visibleTarget.left + visibleTarget.width / 2;
  const centerY = visibleTarget.top + visibleTarget.height / 2;
  const rightSpace = viewport.width - margin - right - gap;
  const leftSpace = obstacle.left - gap - margin;
  const bottomSpace = viewport.height - margin - bottom - gap;
  const topSpace = obstacle.top - gap - margin;
  const horizontalTop = clamp(centerY - height / 2, margin, viewport.height - margin - height);
  const verticalLeft = clamp(centerX - width / 2, margin, viewport.width - margin - width);
  const candidates: Array<CaptionPlacement & { space: number; order: number }> = [];

  if (rightSpace >= width) {
    candidates.push({
      left: right + gap,
      top: horizontalTop,
      width,
      height,
      side: "right",
      space: rightSpace,
      order: 0,
    });
  }
  if (leftSpace >= width) {
    candidates.push({
      left: obstacle.left - gap - width,
      top: horizontalTop,
      width,
      height,
      side: "left",
      space: leftSpace,
      order: 1,
    });
  }
  if (bottomSpace >= height) {
    candidates.push({
      left: verticalLeft,
      top: bottom + gap,
      width,
      height,
      side: "bottom",
      space: bottomSpace,
      order: 2,
    });
  }
  if (topSpace >= height) {
    candidates.push({
      left: verticalLeft,
      top: obstacle.top - gap - height,
      width,
      height,
      side: "top",
      space: topSpace,
      order: 3,
    });
  }

  candidates.sort((first, second) => second.space - first.space || first.order - second.order);
  const best = candidates[0];
  return best === undefined
    ? null
    : { left: best.left, top: best.top, width: best.width, height: best.height, side: best.side };
}

export function placeStatusBubble(
  viewport: Rect,
  cursor: Point,
  size: Size,
  offset = STATUS_OFFSET,
  margin = STATUS_MARGIN,
): Rect | null {
  const availableWidth = viewport.width - margin * 2;
  const availableHeight = viewport.height - margin * 2;
  const width = Math.min(Math.max(0, size.width), availableWidth);
  const height = Math.max(0, size.height);
  if (availableWidth <= 0 || availableHeight <= 0 || width <= 0 || height <= 0) {
    return null;
  }
  if (height > availableHeight) {
    return null;
  }

  let left = cursor.x + offset;
  let top = cursor.y + offset;
  if (left + width > viewport.width - margin) {
    left = cursor.x - offset - width;
  }
  if (top + height > viewport.height - margin) {
    top = cursor.y - offset - height;
  }
  return {
    left: clamp(left, margin, viewport.width - margin - width),
    top: clamp(top, margin, viewport.height - margin - height),
    width,
    height,
  };
}

export function getLanguageAttributes(language: Language): {
  lang: "ur" | "en" | "ur-Latn";
  dir: "rtl" | "ltr";
} {
  return language === "urdu"
    ? { lang: "ur", dir: "rtl" }
    : { lang: language === "romanurdu" ? "ur-Latn" : "en", dir: "ltr" };
}

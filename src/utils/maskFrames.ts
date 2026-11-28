import { Mask, SubMask } from '../types/masks';
import type { Adjustments, MaskContainer } from './adjustments';

// Masks drawn on the canvas are stored in the coordinates of the image as it is displayed: after
// its 90° orientation, flips and straightening rotation, before cropping. `parameters.frame`
// records that display frame, so the masks can be carried along when the image is rotated or
// flipped and stay on the same part of the photo. Mirrors src-tauri/src/masks/frame.rs.

export interface ImageFrame {
  rotation: number;
  flipHorizontal: boolean;
  flipVertical: boolean;
  orientationSteps: number;
  width: number;
  height: number;
}

export interface ImageSize {
  width: number;
  height: number;
}

type Transform = Pick<ImageFrame, 'rotation' | 'flipHorizontal' | 'flipVertical' | 'orientationSteps'>;
type Point = { x: number; y: number };
type Values = Record<string, unknown>;
type Line = Values & { points?: Array<Values> };
type PenPoint = Values & { x?: unknown; y?: unknown };

const SENTINEL = -9999;
const FRAMED_TYPES = new Set<string>([
  Mask.Radial,
  Mask.Rectangle,
  Mask.Linear,
  Mask.Pen,
  Mask.Brush,
  Mask.Flow,
  Mask.MatchBrush,
  Mask.Color,
  Mask.Luminance,
]);
// AI results live in the unrotated source frame. Their frame only marks them as following the
// image, so the renderer places them with its current transform; their parameters stay as they
// are, because a subject box has to keep the transform it was drawn under.
const AI_TYPES = new Set<string>([
  Mask.AiSubject,
  Mask.AiForeground,
  Mask.AiSky,
  Mask.AiText,
  Mask.AiFace,
  Mask.AiDepth,
]);
// These keep the transform they were drawn under in their own parameters, which their renderers
// use to map between the display and the source image.
const OWN_TRANSFORM_TYPES = new Set<string>([Mask.MatchBrush, Mask.Color, Mask.Luminance]);

const numberOr = (value: unknown, fallback: number) => (typeof value === 'number' ? value : fallback);

const transformOf = (source: Values | null | undefined): Transform => ({
  rotation: numberOr(source?.rotation, 0),
  flipHorizontal: !!source?.flipHorizontal,
  flipVertical: !!source?.flipVertical,
  orientationSteps: ((numberOr(source?.orientationSteps, 0) % 4) + 4) % 4,
});

const displaySize = (frame: ImageFrame) =>
  frame.orientationSteps % 2 === 1 ? { w: frame.height, h: frame.width } : { w: frame.width, h: frame.height };

const displayToSource = (frame: ImageFrame, { x, y }: Point): Point => {
  const { w, h } = displaySize(frame);
  const angle = (frame.rotation * Math.PI) / 180;
  const [sin, cos] = [Math.sin(angle), Math.cos(angle)];
  const [dx, dy] = [x - w / 2, y - h / 2];
  let rx = dx * cos + dy * sin + w / 2;
  let ry = -dx * sin + dy * cos + h / 2;
  if (frame.flipHorizontal) rx = w - rx;
  if (frame.flipVertical) ry = h - ry;
  switch (frame.orientationSteps) {
    case 1:
      return { x: ry, y: w - rx };
    case 2:
      return { x: w - rx, y: h - ry };
    case 3:
      return { x: h - ry, y: rx };
    default:
      return { x: rx, y: ry };
  }
};

const sourceToDisplay = (frame: ImageFrame, { x, y }: Point): Point => {
  const { w, h } = displaySize(frame);
  let [ox, oy] = [x, y];
  if (frame.orientationSteps === 1) [ox, oy] = [w - y, x];
  else if (frame.orientationSteps === 2) [ox, oy] = [w - x, h - y];
  else if (frame.orientationSteps === 3) [ox, oy] = [y, h - x];
  if (frame.flipHorizontal) ox = w - ox;
  if (frame.flipVertical) oy = h - oy;
  const angle = (frame.rotation * Math.PI) / 180;
  const [sin, cos] = [Math.sin(angle), Math.cos(angle)];
  const [dx, dy] = [ox - w / 2, oy - h / 2];
  return { x: dx * cos - dy * sin + w / 2, y: dx * sin + dy * cos + h / 2 };
};

const isFrame = (value: unknown): value is ImageFrame =>
  numberOr((value as Values | undefined)?.width, 0) > 0 && numberOr((value as Values | undefined)?.height, 0) > 0;

const sameFrame = (a: ImageFrame, b: ImageFrame) =>
  a.rotation === b.rotation &&
  a.flipHorizontal === b.flipHorizontal &&
  a.flipVertical === b.flipVertical &&
  a.orientationSteps === b.orientationSteps &&
  a.width === b.width &&
  a.height === b.height;

const mapPoint = <T extends Values>(point: T, xKey: string, yKey: string, map: (p: Point) => Point): T => {
  const [x, y] = [point?.[xKey], point?.[yKey]];
  if (typeof x !== 'number' || typeof y !== 'number' || x <= SENTINEL || y <= SENTINEL) return point;
  const mapped = map({ x, y });
  return { ...point, [xKey]: mapped.x, [yKey]: mapped.y };
};

// Pen handles are offsets from their point, so they turn with it.
const mapPenPoint = (point: PenPoint, map: (p: Point) => Point): PenPoint => {
  const { x, y } = point;
  if (typeof x !== 'number' || typeof y !== 'number') return point;
  const mapped = map({ x, y });
  const handle = (dx: unknown, dy: unknown) => {
    if (typeof dx !== 'number' || typeof dy !== 'number') return null;
    const end = map({ x: x + dx, y: y + dy });
    return { x: end.x - mapped.x, y: end.y - mapped.y };
  };
  const handleIn = handle(point.inX, point.inY);
  const handleOut = handle(point.outX, point.outY);
  return {
    ...point,
    x: mapped.x,
    y: mapped.y,
    ...(handleIn ? { inX: handleIn.x, inY: handleIn.y } : {}),
    ...(handleOut ? { outX: handleOut.x, outY: handleOut.y } : {}),
  };
};

const mapGeometry = (type: string, params: Values, map: (p: Point) => Point): Values => {
  switch (type) {
    case Mask.Radial:
    case Mask.Rectangle: {
      const { centerX, centerY } = params;
      if (typeof centerX !== 'number' || typeof centerY !== 'number' || centerX <= SENTINEL || centerY <= SENTINEL) {
        return params;
      }
      const angle = (numberOr(params.rotation, 0) * Math.PI) / 180;
      const center = map({ x: centerX, y: centerY });
      const axis = map({ x: centerX + Math.cos(angle), y: centerY + Math.sin(angle) });
      const rotation = (Math.atan2(axis.y - center.y, axis.x - center.x) * 180) / Math.PI;
      return { ...params, centerX: center.x, centerY: center.y, rotation };
    }
    case Mask.Linear:
      return mapPoint(mapPoint(params, 'startX', 'startY', map), 'endX', 'endY', map);
    case Mask.Color:
    case Mask.Luminance:
      return mapPoint(params, 'targetX', 'targetY', map);
    case Mask.Pen:
      return { ...params, points: ((params.points as Array<PenPoint>) || []).map((point) => mapPenPoint(point, map)) };
    case Mask.Brush:
    case Mask.Flow:
    case Mask.MatchBrush:
      return {
        ...params,
        lines: ((params.lines as Array<Line>) || []).map((line) => ({
          ...line,
          points: (line.points || []).map((point) => mapPoint(point, 'x', 'y', map)),
        })),
      };
    default:
      return params;
  }
};

// The frame a sub-mask's geometry is expressed in. Masks from before frames were recorded are in
// the frame their adjustments are displayed in, or the one their own transform records.
const frameOf = (subMask: SubMask, adjustments: Adjustments, size: ImageSize | null): ImageFrame | null => {
  const params = subMask.parameters;
  const recorded = isFrame(params?.frame) ? params.frame : null;
  const stored = recorded ?? size;
  if (!stored) return null;
  const transform = transformOf(OWN_TRANSFORM_TYPES.has(subMask.type) ? params : (recorded ?? adjustments));
  return { ...transform, width: stored.width, height: stored.height };
};

const followImageTransform = (subMask: SubMask, adjustments: Adjustments, size: ImageSize | null): SubMask => {
  const isAi = AI_TYPES.has(subMask.type);
  if ((!FRAMED_TYPES.has(subMask.type) && !isAi) || !subMask.parameters) return subMask;
  const frame = frameOf(subMask, adjustments, size);
  if (!frame) return subMask;

  const transform = transformOf(adjustments);
  const current: ImageFrame = { ...transform, width: frame.width, height: frame.height };
  if (isFrame(subMask.parameters.frame) && sameFrame(subMask.parameters.frame, current) && sameFrame(frame, current)) {
    return subMask;
  }
  if (isAi) return { ...subMask, parameters: { ...subMask.parameters, frame: current } };

  let parameters = subMask.parameters;
  if (!sameFrame(frame, current) && !parameters.isInitialDraw) {
    parameters = mapGeometry(subMask.type, parameters, (point) =>
      sourceToDisplay(current, displayToSource(frame, point)),
    );
  }
  parameters = {
    ...parameters,
    frame: current,
    ...(OWN_TRANSFORM_TYPES.has(subMask.type) ? transform : {}),
  };
  return { ...subMask, parameters };
};

// Keeps every mask in the frame `adjustments` is displayed in. Masks without a recorded frame are
// given one once `size` (the image the adjustments belong to) is known. Returns `adjustments`
// itself when nothing had to change.
export const withMasksInDisplayFrame = (adjustments: Adjustments, size: ImageSize | null): Adjustments => {
  const masks = adjustments?.masks;
  if (!masks?.length) return adjustments;

  let changed = false;
  const followed = masks.map((container: MaskContainer) => {
    const subMasks = container.subMasks.map((subMask) => followImageTransform(subMask, adjustments, size));
    if (subMasks.every((subMask, index) => subMask === container.subMasks[index])) return container;
    changed = true;
    return { ...container, subMasks };
  });
  return changed ? { ...adjustments, masks: followed } : adjustments;
};

// Frames belong to one image. Masks copied elsewhere drop them and keep their on-screen position.
export const withoutMaskFrames = (masks: Array<MaskContainer>): Array<MaskContainer> =>
  masks.map((container) => ({ ...container, subMasks: container.subMasks.map(withoutMaskFrame) }));

export const withoutMaskFrame = (subMask: SubMask): SubMask => {
  if (!subMask.parameters?.frame) return subMask;
  const { frame: _frame, ...parameters } = subMask.parameters;
  return { ...subMask, parameters };
};

export const ISLAND_CIRCLE_DIAMETER = 12;
export const ISLAND_OPEN_DURATION_MS = 280;
export const ISLAND_CLOSE_DURATION_MS = 220;
export const ISLAND_OPEN_RADIUS_PX = 26;

function clamp(value, minimum, maximum) {
  return Math.max(minimum, Math.min(value, maximum));
}

// Equal rendered width and height keep the collapsed surface circular even
// though the full bar is much wider than it is tall.
export function islandScale(width, height) {
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
    return {
      x: ISLAND_CIRCLE_DIAMETER / 520,
      y: ISLAND_CIRCLE_DIAMETER / 196,
    };
  }

  const diameter = Math.min(ISLAND_CIRCLE_DIAMETER, width, height);
  return { x: diameter / width, y: diameter / height };
}

export function islandDuration(from, to) {
  const distance = Math.abs(to - from);
  if (distance === 0) return 0;
  return (to > from ? ISLAND_OPEN_DURATION_MS : ISLAND_CLOSE_DURATION_MS) * distance;
}

// Sample by elapsed time, not by frame count. A 144 Hz display therefore gets
// more intermediate frames without changing the speed of the animation.
export function sampleIsland(from, to, elapsedMs, durationMs) {
  if (from === to || !Number.isFinite(durationMs) || durationMs <= 0) {
    return { progress: to, done: true };
  }

  const elapsed = Number.isFinite(elapsedMs) ? Math.max(0, elapsedMs) : 0;
  const t = clamp(elapsed / durationMs, 0, 1);
  if (t === 0) return { progress: from, done: false };
  if (t === 1) return { progress: to, done: true };

  // Respond immediately, then settle gently. Using the same ease-out toward
  // either endpoint keeps opening and closing light instead of wind-up heavy.
  const eased = 1 - Math.pow(1 - t, 3);
  return { progress: from + (to - from) * eased, done: false };
}

export function islandBorderRadius(progress) {
  const p = clamp(progress, 0, 1);
  const percentage = (50 * (1 - p)).toFixed(3);
  const pixels = (ISLAND_OPEN_RADIUS_PX * p).toFixed(3);
  return `calc(${percentage}% + ${pixels}px)`;
}

export function islandContentOpacity(progress) {
  const p = clamp((progress - 0.74) / 0.26, 0, 1);
  return p * p * (3 - 2 * p);
}

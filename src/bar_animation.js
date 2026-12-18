export const ISLAND_CLOSE_WAIT_MS = 380;

function clamp(value, minimum, maximum) {
  return Math.max(minimum, Math.min(value, maximum));
}

export function islandScale(width, height) {
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
    return { x: 0.24, y: 0.18 };
  }

  return {
    x: clamp(124 / width, 0.08, 0.48),
    y: clamp(34 / height, 0.1, 0.32),
  };
}

export function islandCloseWait(reducedMotion) {
  return reducedMotion ? 0 : ISLAND_CLOSE_WAIT_MS;
}

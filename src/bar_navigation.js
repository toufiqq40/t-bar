function clampIndex(index, count) {
  if (count <= 0) return 0;
  return Math.max(0, Math.min(Number.isInteger(index) ? index : 0, count - 1));
}

export function barZoneItems(zone, games, actions) {
  return zone === "actions" ? actions : games;
}

/**
 * Axis-specific navigation for the two normal-bar columns.
 * Horizontal input always targets games; vertical input always targets actions.
 * Actions wrap at both ends. Confirmation dialogs are handled separately.
 */
export function barNavigationTarget({
  zone,
  index,
  direction,
  delta,
  gameCount,
  actionCount,
  preferredGameIndex = 0,
}) {
  const step = Math.sign(delta) || 0;
  const currentZone =
    zone === "actions" && actionCount > 0
      ? "actions"
      : gameCount > 0
        ? "games"
        : actionCount > 0
          ? "actions"
          : "games";
  const count = currentZone === "actions" ? actionCount : gameCount;
  const currentIndex = clampIndex(index, count);
  const current = { zone: currentZone, index: currentIndex };

  if (step === 0) return current;

  if (direction === "horizontal") {
    if (gameCount === 0) return current;
    if (currentZone !== "games") {
      return {
        zone: "games",
        index: clampIndex(preferredGameIndex, gameCount),
      };
    }
    return {
      zone: "games",
      index: clampIndex(currentIndex + step, gameCount),
    };
  }

  if (direction === "vertical") {
    if (actionCount === 0) return current;
    if (currentZone !== "actions") {
      return {
        zone: "actions",
        index: step < 0 ? actionCount - 1 : 0,
      };
    }
    return {
      zone: "actions",
      index: (currentIndex + step + actionCount) % actionCount,
    };
  }

  return current;
}

function clampIndex(index, count) {
  if (count <= 0) return 0;
  return Math.max(0, Math.min(Number.isInteger(index) ? index : 0, count - 1));
}

export function barZoneItems(zone, games, actions) {
  return zone === "actions" ? actions : games;
}

/**
 * Spatial navigation for the two normal-bar columns. Right from the last game
 * enters the actions; Left returns to games. Action Up/Down navigation wraps.
 * Confirmation dialogs are handled separately by bar.js.
 */
export function barNavigationTarget({
  zone,
  index,
  direction,
  delta,
  gameCount,
  actionCount,
  preferredGameIndex = 0,
  preferredActionIndex = 0,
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

  if (step === 0 || count === 0) return current;

  if (currentZone === "actions") {
    if (direction === "vertical") {
      return {
        zone: "actions",
        index: (currentIndex + step + actionCount) % actionCount,
      };
    }
    if (direction === "horizontal" && step < 0 && gameCount > 0) {
      return {
        zone: "games",
        index: clampIndex(preferredGameIndex, gameCount),
      };
    }
    return current;
  }

  if (direction !== "horizontal") return current;

  if (step < 0) {
    return { zone: "games", index: clampIndex(currentIndex - 1, gameCount) };
  }
  if (currentIndex < gameCount - 1) {
    return { zone: "games", index: currentIndex + 1 };
  }
  if (actionCount > 0) {
    return {
      zone: "actions",
      index: clampIndex(preferredActionIndex, actionCount),
    };
  }
  return current;
}

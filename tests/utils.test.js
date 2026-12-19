import test from "node:test";
import assert from "node:assert/strict";
import {
  SESSION_BADGE_GRACE_MS,
  formatHours,
  formatTimerHMS,
  hoursToSeconds,
  playtimeSecondsForSave,
  secondsToHoursInput,
  sessionBadgeVisible,
} from "../src/utils.js";

test("playtime display and timer formatting", () => {
  assert.equal(formatHours(3600), "1.0h");
  assert.equal(formatHours(undefined), "0.0h");
  assert.equal(formatHours(0), "0.0h");
  // Sub-hour sessions must not render as a misleading "0.0h".
  assert.equal(formatHours(1), "1m");
  assert.equal(formatHours(30), "1m");
  assert.equal(formatHours(1500), "25m");
  assert.equal(formatHours(3599), "59m");
  assert.equal(formatTimerHMS(3661), "01:01:01");
  assert.equal(formatTimerHMS(undefined), "00:00:00");
});

test("the session badge shows only while a game runs or during its minute of grace", () => {
  assert.equal(sessionBadgeVisible(true, null, 0), true, "running session");
  assert.equal(
    sessionBadgeVisible(false, 1_000_000, 1_000_000 + SESSION_BADGE_GRACE_MS - 1),
    true,
    "inside the grace window",
  );
  assert.equal(
    sessionBadgeVisible(false, 1_000_000, 1_000_000 + SESSION_BADGE_GRACE_MS),
    false,
    "grace expired",
  );
  assert.equal(sessionBadgeVisible(false, null, 9_999_999), false, "never ran");
  // A stale "running" payload arriving after the exit must not stretch the
  // one-minute pause: the ended timestamp alone rules.
  assert.equal(
    sessionBadgeVisible(true, 1_000_000, 1_000_000 + SESSION_BADGE_GRACE_MS - 1),
    true,
    "running payload inside the pause",
  );
  assert.equal(
    sessionBadgeVisible(true, 1_000_000, 1_000_000 + SESSION_BADGE_GRACE_MS),
    false,
    "running payload cannot extend the pause",
  );
});

test("unchanged playtime survives opening and saving the edit modal exactly", () => {
  for (const seconds of [0, 1, 60, 1790, 3540, 3660, 7259, 123456789]) {
    const input = secondsToHoursInput(seconds);
    assert.equal(playtimeSecondsForSave(input, input, seconds), seconds);
  }
});

test("explicit playtime edits are converted once", () => {
  assert.equal(playtimeSecondsForSave("1.5", "0", 0), 5400);
  assert.equal(hoursToSeconds("0.000277777777777778"), 1);
  assert.equal(
    playtimeSecondsForSave("0.00027777777777777780", "0.0002777777777777778", 1),
    1
  );
});

test("invalid playtime is rejected instead of silently becoming zero", () => {
  for (const value of ["", "-1", "abc", "Infinity"]) {
    assert.throws(() => hoursToSeconds(value));
  }
  assert.throws(() => secondsToHoursInput(-1));
  assert.throws(() => secondsToHoursInput(1.5));
});

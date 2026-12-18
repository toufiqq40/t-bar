import test from "node:test";
import assert from "node:assert/strict";
import {
  formatHours,
  formatTimerHMS,
  hoursToSeconds,
  playtimeSecondsForSave,
  secondsToHoursInput,
} from "../src/utils.js";

test("playtime display and timer formatting", () => {
  assert.equal(formatHours(3600), "1.0h");
  assert.equal(formatHours(undefined), "0.0h");
  assert.equal(formatTimerHMS(3661), "01:01:01");
  assert.equal(formatTimerHMS(undefined), "00:00:00");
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

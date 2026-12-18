export function formatHours(seconds) {
  const value = Number(seconds);
  return `${((Number.isFinite(value) ? value : 0) / 3600).toFixed(1)}h`;
}

export function formatTimerHMS(totalSeconds) {
  const value = Number(totalSeconds);
  const s = Math.max(0, Math.floor(Number.isFinite(value) ? value : 0));
  const hrs = Math.floor(s / 3600);
  const mins = Math.floor((s % 3600) / 60);
  const secs = s % 60;
  const pad = (n) => String(n).padStart(2, "0");
  return `${pad(hrs)}:${pad(mins)}:${pad(secs)}`;
}

function validatedSeconds(seconds) {
  const value = Number(seconds);
  if (!Number.isSafeInteger(value) || value < 0) {
    throw new Error("Playtime must be a non-negative whole number of seconds.");
  }
  return value;
}

export function secondsToHoursInput(seconds) {
  return String(validatedSeconds(seconds) / 3600);
}

export function hoursToSeconds(value) {
  if (String(value).trim() === "") {
    throw new Error("Enter a valid playtime in hours.");
  }
  const hours = Number(value);
  if (!Number.isFinite(hours) || hours < 0) {
    throw new Error("Playtime must be a non-negative number of hours.");
  }
  return validatedSeconds(Math.round(hours * 3600));
}

export function playtimeSecondsForSave(value, originalValue, originalSeconds) {
  if (value === originalValue) return validatedSeconds(originalSeconds);
  const numericValue = Number(value);
  const numericOriginal = Number(originalValue);
  if (
    String(value).trim() !== "" &&
    String(originalValue ?? "").trim() !== "" &&
    Number.isFinite(numericValue) &&
    numericValue === numericOriginal
  ) {
    return validatedSeconds(originalSeconds);
  }
  return hoursToSeconds(value);
}

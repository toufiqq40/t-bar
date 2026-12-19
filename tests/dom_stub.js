// Minimal DOM stand-in so src/bar.js can be exercised in plain Node without
// a browser or a jsdom dependency. Only the pieces bar.js touches are real.
export class El {
  constructor(tag = "div") {
    this.tagName = tag.toUpperCase();
    this.children = [];
    this.dataset = {};
    this._classes = new Set();
    this._html = "";
    this.textContent = "";
    this.parent = null;
    this.style = {
      setProperty() {},
      removeProperty() {},
      getPropertyValue() {
        return "";
      },
    };
    this.offsetWidth = 300;
    this.offsetHeight = 120;
    const self = this;
    this.classList = {
      add: (...names) => names.forEach((name) => self._classes.add(name)),
      remove: (...names) => names.forEach((name) => self._classes.delete(name)),
      toggle: (name, force) => {
        const on = force === undefined ? !self._classes.has(name) : !!force;
        if (on) self._classes.add(name);
        else self._classes.delete(name);
        return on;
      },
      contains: (name) => self._classes.has(name),
    };
  }
  get className() {
    return [...this._classes].join(" ");
  }
  set className(value) {
    this._classes = new Set(String(value).split(/\s+/).filter(Boolean));
  }
  get innerHTML() {
    return this._html;
  }
  set innerHTML(value) {
    this._html = String(value);
    if (this._html === "") this.children = [];
  }
  appendChild(child) {
    if (child.parent) child.remove();
    this.children.push(child);
    child.parent = this;
    return child;
  }
  remove() {
    if (!this.parent) return;
    const index = this.parent.children.indexOf(this);
    if (index >= 0) this.parent.children.splice(index, 1);
    this.parent = null;
  }
  get firstChild() {
    return this.children[0] || null;
  }
  get lastChild() {
    return this.children[this.children.length - 1] || null;
  }
  matches(selector) {
    return selector.split(",").some((part) => {
      const match = /^([a-zA-Z]*)((?:\.[\w-]+)*)$/.exec(part.trim());
      if (!match) return false;
      const [, tag, classes] = match;
      if (tag && this.tagName !== tag.toUpperCase()) return false;
      return classes
        .split(".")
        .filter(Boolean)
        .every((name) => this._classes.has(name));
    });
  }
  find(selector, out = []) {
    for (const child of this.children) {
      if (child.matches(selector)) out.push(child);
      child.find(selector, out);
    }
    return out;
  }
  querySelector(selector) {
    return this.find(selector)[0] || null;
  }
  querySelectorAll(selector) {
    return this.find(selector);
  }
  getBoundingClientRect() {
    const { offsetWidth: width, offsetHeight: height } = this;
    return { left: 0, right: width, top: 0, bottom: height, width, height };
  }
  addEventListener() {}
  removeEventListener() {}
  scrollIntoView() {}
  closest(selector) {
    let node = this;
    while (node) {
      if (node.matches(selector)) return node;
      node = node.parent;
    }
    return null;
  }
  setAttribute() {}
  focus() {}
  blur() {}
}

const trackedIntervals = new Set();
let intervalTrackingInstalled = false;

function trackInterval() {
  if (intervalTrackingInstalled) return;
  intervalTrackingInstalled = true;
  const realSetInterval = globalThis.setInterval;
  globalThis.setInterval = (fn, ms) => {
    const id = realSetInterval(fn, ms);
    trackedIntervals.add(id);
    return id;
  };
}

function clearTrackedIntervals() {
  for (const id of trackedIntervals) clearInterval(id);
  trackedIntervals.clear();
}

function element(registry, tag, className, id, action) {
  const node = new El(tag);
  if (className) node.className = className;
  if (id) {
    node.id = id;
    registry.set(id, node);
  }
  if (action) node.dataset.action = action;
  return node;
}

/**
 * Installs a fake document/window for src/bar.js and returns handles to the
 * nodes, the Tauri event handlers and the recorded IPC calls.
 */
export function installBarStub({ games, session, overlay = { rtss_running: true, owned_running: true } }) {
  const registry = new Map();
  const handlers = {};
  const calls = [];
  const state = { games, session: { ...session }, overlay: { ...overlay } };

  const body = new El("body");
  const shell = element(registry, "div", "bar-shell", "barShell");
  body.appendChild(shell);
  shell.appendChild(new El("div")).className = "bar-surface";

  const normalView = element(registry, "div", "normal-view", "normalView");
  shell.appendChild(normalView);
  const statusStrip = element(registry, "div", "status-strip");
  normalView.appendChild(statusStrip);
  const statusLeft = element(registry, "div", "status-left");
  statusStrip.appendChild(statusLeft);
  statusLeft.appendChild(element(registry, "span", "", "statusDate"));
  statusLeft.appendChild(element(registry, "span", "dot"));
  statusLeft.appendChild(element(registry, "span", "", "statusTime"));
  statusLeft.appendChild(element(registry, "span", "session-badge idle", "sessionTimer"));
  const contentRow = element(registry, "div", "content-row");
  normalView.appendChild(contentRow);
  contentRow.appendChild(element(registry, "div", "games-strip", "gamesStrip"));
  const actionsStrip = element(registry, "div", "actions-strip hidden", "actionsStrip");
  contentRow.appendChild(actionsStrip);
  const osd = element(registry, "button", "pill nav-item hidden", "pillOsd", "osd");
  osd.appendChild(element(registry, "span", "pill-dot on", "osdDot"));
  osd.appendChild(element(registry, "span", "", "osdLabel"));
  actionsStrip.appendChild(osd);
  actionsStrip.appendChild(
    element(registry, "button", "pill nav-item hidden", "pillExitTools", "exit-tools")
  );
  actionsStrip.appendChild(element(registry, "button", "pill danger nav-item hidden", "pillKill", "kill"));

  const confirmView = element(registry, "div", "confirm-view hidden", "confirmView");
  shell.appendChild(confirmView);
  confirmView.appendChild(element(registry, "div", "confirm-title", "confirmTitle"));
  confirmView.appendChild(element(registry, "div", "confirm-sub", "confirmSub"));
  const confirmButtons = element(registry, "div", "confirm-buttons");
  confirmView.appendChild(confirmButtons);
  confirmButtons.appendChild(
    element(registry, "button", "confirm-btn danger confirm-nav", "confirmYesBtn", "confirm-yes")
  );
  confirmButtons.appendChild(
    element(registry, "button", "confirm-btn cancel confirm-nav", "confirmNoBtn", "confirm-no")
  );

  globalThis.document = {
    getElementById: (id) => registry.get(id) || null,
    createElement: (tag) => new El(tag),
    querySelector: (selector) => body.querySelector(selector),
    querySelectorAll: (selector) => body.querySelectorAll(selector),
    addEventListener: (type, fn) => {
      handlers[`document:${type}`] = fn;
    },
  };

  globalThis.window = {
    __TAURI__: {
      core: {
        invoke: async (command, args) => {
          calls.push([command, args]);
          switch (command) {
            case "get_data":
              return { games: state.games, settings: { use_24h_clock: false, ui_muted: false, ui_volume: 0.6 } };
            case "get_active_session":
              // null reproduces a malformed/empty backend payload.
              return state.session === null ? null : { ...state.session };
            case "get_overlay_status":
              return { ...state.overlay };
            case "get_osd_state":
              return true;
            case "exit_overlay_tools":
              return { rtss_running: true, owned_running: false };
            case "toggle_rtss_osd":
              if (state.osdTogglePending) {
                // Lets tests hold a toggle "in flight" to exercise the
                // frontend's rapid-repeat guard.
                return new Promise((resolve) => {
                  state.resolveOsdToggle = resolve;
                });
              }
              return false;
            case "launch_game":
              if (state.launchPending) {
                // Holds a launch "in flight" so tests can exercise the
                // per-action guard without racing the backend.
                return new Promise((resolve) => {
                  state.resolveLaunch = resolve;
                });
              }
              return null;
            case "force_kill_game":
              state.session = { running: false, game_id: null, game_name: null, elapsed_seconds: 0 };
              return { ...state.session };
            case "hide_bar":
              if (state.failHide) {
                state.failHide = false;
                throw "Could not hide the bar (simulated).";
              }
              return null;
            default:
              return null;
          }
        },
        convertFileSrc: (path) => `asset://${path}`,
      },
      event: {
        listen: async (name, fn) => {
          handlers[name] = fn;
          return () => {};
        },
      },
    },
    addEventListener: (type, fn) => {
      handlers[`window:${type}`] = fn;
    },
    matchMedia: () => ({ matches: false }),
  };

  // Track timers so the test process can shut down cleanly. bar.js keeps a
  // status-clock interval alive while the bar is open.
  trackInterval();
  globalThis.requestAnimationFrame = (fn) => setTimeout(() => fn(performance.now()), 0);
  globalThis.cancelAnimationFrame = (id) => clearTimeout(id);
  globalThis.alert = (message) => {
    state.lastAlert = String(message);
  };

  return {
    registry,
    handlers,
    calls,
    state,
    body,
    stopTimers: clearTrackedIntervals,
  };
}

export const nextFrames = (ms = 80) => new Promise((resolve) => setTimeout(resolve, ms));

import {
  colos,
  EDGE_KINDS,
  type EdgeMinute,
  fitMap,
  isLand,
  LAKE,
  landPoints,
  type LiveBatch,
  type MapFrame,
  onLand,
  ORIGIN,
  project,
  statusClass,
} from "./feed";
import { CLOUDFLARE_COLOS } from "./geo-data";

/** The zoom the map is drawn at: `scale` times its size, moved by `x`, `y` as shares of the canvas. */
export interface LiveMapView {
  scale: number;
  x: number;
  y: number;
}

/** The map's colors, read from the `--live-map-*` tokens by the component that owns the canvases. */
export interface LiveMapPalette {
  land: string;
  edge: string;
  request: string;
  ok: string;
  clientError: string;
  serverError: string;
  origin: string;
  apiCache: string;
  website: string;
  assets: string;
  other: string;
  lake: string;
}

/** Color slots: a request on its way in, its response by status, then the five kinds served without our server. */
const SLOT_LAYERS = ["request", "ok", "clientError", "serverError", ...EDGE_KINDS] as const;
/** What the map draws, each of which the reader can hide: the color slots (the lake's with its mark), and our server. */
export type LiveMapLayer = (typeof SLOT_LAYERS)[number] | "origin";
const IN = 0;
const OK = 1;
const EDGE_SLOT = 4;
const SLOTS = 9;
const LAKE_SLOT = EDGE_SLOT + EDGE_KINDS.indexOf("lake");

/**
 * A request's round trip. To our server: client → its Cloudflare edge → the data center that hands it to us → our
 * server, and back. Answered by Cloudflare: client → its edge → back. A data lake file that is not in the edge's
 * cache: client → its edge → the lake in Europe → back. Stops that coincide are dropped.
 */
interface Flight {
  born: number;
  /** The stops from the client on, as x, y pairs. */
  points: number[];
  /** Milliseconds of each leg (between consecutive stops). */
  legs: number[];
  /** Their sum, filled in on the first frame that draws the trip. */
  travel?: number;
  /** Time at the last stop before the way back. */
  dwell: number;
  /** Color slots on the way in and on the way back. */
  inSlot: number;
  outSlot: number;
  /** Data centers on the way, which pulse when the trip starts. */
  colos: string[];
}

/** Most trips on screen; past it new ones are dropped until old ones land. Each costs one small rectangle a frame. */
const MAX_FLIGHTS = 12_000;
/** How long a request's time at our server shows at most, so a slow one does not park a dot for 20 s. */
const MAX_DWELL_MS = 1500;
/** The share of a leg its trail covers behind the moving dot. */
const TRAIL = 0.3;
const TRAIL_STEPS = 4;
/** How long a request shows without motion (reduced motion). */
const STILL_MS = 1200;
/** Pulse of a data center or our server, decaying by half every this many ms. */
const PULSE_HALF_LIFE_MS = 350;
/**
 * Lowest gap between two frames: 30 fps. Each frame redraws every trip on screen (thousands with Cloudflare's
 * traffic), and at 60 fps that alone kept the main thread busy enough to make the page around it stutter.
 */
const FRAME_MS = 32;
/** Longest frame step the Cloudflare traffic is played out for, so a frame after a stall does not burst. */
const MAX_STEP_MS = 250;
/**
 * How far around its data center a Cloudflare-served client is drawn, in degrees (one standard deviation of
 * longitude; latitude 0.7 of it): the region it serves. Only points on land are kept.
 */
const EDGE_SPREAD = 10;
/** Tries for a point on land before a client is drawn at its data center. */
const LAND_TRIES = 20;
/**
 * Where a scattered client may land: south of the Arctic Circle and north of the Southern Ocean. The land grid counts
 * Greenland and the Arctic islands as land, and a cloud around Stockholm or Anchorage reached them.
 */
const POPULATED_NORTH = 66;
const POPULATED_SOUTH = -56;

/** A normally distributed number (Box-Muller), for the spread of clients around a data center. */
function gauss(): number {
  return Math.sqrt(-2 * Math.log(Math.random() || 1e-9)) * Math.cos(2 * Math.PI * Math.random());
}

/**
 * Draws the live request map: a dotted world and Cloudflare's data centers on a still canvas, and on a second one
 * every request as a dot travelling its round trip with a trail over the last stretch of its leg.
 * Nothing runs while nothing moves: the frame loop stops once the last trip lands and the pulses fade.
 */
export class LiveMapRenderer {
  private readonly ctx: CanvasRenderingContext2D;
  private frame: MapFrame = { x: 0, y: 0, width: 0, height: 0 };
  private dpr = 1;
  private size = { width: 0, height: 0 };
  private view: LiveMapView = { scale: 1, x: 0, y: 0 };
  /** The view changed since the world was last painted: it is repainted with the next frame of traffic. */
  private viewDirty = false;
  private origin: [number, number] = [0, 0];
  private lake: [number, number] = [0, 0];
  private flights: Flight[] = [];
  private pending: { due: number; flight: Omit<Flight, "born"> }[] = [];
  private edgeMinute: EdgeMinute | null = null;
  /** Requests of each Cloudflare group owed but not yet drawn: fractions carried between frames. */
  private edgeOwed: number[] = [];
  private pulses = new Map<string, number>();
  /** Where each data center is drawn on the current frame, moved onto the map's coast if it sits off it. */
  private coloPoints = new Map<string, [number, number] | null>();
  private originPulse = 0;
  private lakePulse = 0;
  /** Color slots the reader hid, and whether our server is hidden. */
  private hidden: boolean[] = SLOT_LAYERS.map(() => false);
  private originHidden = false;
  private raf = 0;
  private last = 0;
  private stopped = false;

  constructor(
    private readonly background: HTMLCanvasElement,
    private readonly canvas: HTMLCanvasElement,
    private palette: LiveMapPalette,
    private still: boolean,
  ) {
    const ctx = canvas.getContext("2d", { alpha: true });
    if (!ctx) throw new Error("2D canvas unavailable");
    this.ctx = ctx;
  }

  /** Sizes both canvases to `width` × `height` CSS pixels and redraws the world. */
  resize(width: number, height: number) {
    this.dpr = Math.min(window.devicePixelRatio || 1, 2);
    for (const canvas of [this.background, this.canvas]) {
      canvas.width = Math.round(width * this.dpr);
      canvas.height = Math.round(height * this.dpr);
    }
    this.size = { width, height };
    this.frame = fitMap(width, height);
    this.coloPoints.clear();
    this.origin = project(this.frame, ORIGIN.lat, ORIGIN.lon);
    this.lake = project(this.frame, LAKE.lat, LAKE.lon);
    // Trips in flight were placed on the old frame.
    this.flights = [];
    this.pending = [];
    this.paintBackground();
    this.wake();
  }

  setPalette(palette: LiveMapPalette) {
    this.palette = palette;
    this.paintBackground();
    this.wake();
  }

  /** Zooms the map; the world and the traffic follow on the next frame. */
  setView(view: LiveMapView) {
    this.view = view;
    this.viewDirty = true;
    this.wake();
  }

  /** Draws only the layers `shown` says, from the next frame on, trips already in flight included. */
  setShown(shown: (layer: LiveMapLayer) => boolean) {
    this.hidden = SLOT_LAYERS.map((layer) => !shown(layer));
    this.originHidden = !shown("origin");
    this.wake();
  }

  setStill(still: boolean) {
    this.still = still;
    this.wake();
  }

  /** The minute of Cloudflare-served traffic to play out from now on; null stops it. */
  setEdgeMinute(minute: EdgeMinute | null) {
    this.edgeMinute = minute;
    this.edgeOwed = minute ? minute.groups.map(() => Math.random()) : [];
    this.wake();
  }

  /** Queues a batch's requests to start at the moment they finished, half a second behind the server. */
  push(batch: LiveBatch) {
    if (!this.frame.width) return;
    const now = performance.now();
    for (const r of batch.requests) {
      const points: number[] = [];
      const visited: string[] = [];
      if (r.lat !== null && r.lon !== null) this.stop(points, ...project(this.frame, ...onLand(r.lat, r.lon)));
      for (const code of [r.edge, r.hop]) {
        const at = code ? this.coloAt(code) : null;
        if (!code || !at) continue;
        this.stop(points, at[0], at[1]);
        if (!visited.includes(code)) visited.push(code);
      }
      this.stop(points, this.origin[0], this.origin[1]);
      if (points.length < 4) continue;
      const cls = statusClass(r.status);
      this.pending.push({
        due: now + r.offsetMs,
        flight: {
          points,
          legs: this.legs(points),
          dwell: Math.min(MAX_DWELL_MS, Math.max(60, r.durationMs)),
          inSlot: IN,
          outSlot: cls === "ok" ? OK : cls === "client-error" ? OK + 1 : OK + 2,
          colos: visited,
        },
      });
    }
    this.wake();
  }

  destroy() {
    this.stopped = true;
    cancelAnimationFrame(this.raf);
  }

  private stop(points: number[], x: number, y: number) {
    // A stop within a pixel of the last one is the same place.
    const n = points.length;
    if (n && Math.hypot(points[n - 2] - x, points[n - 1] - y) < 1) return;
    points.push(x, y);
  }

  private legs(points: number[]): number[] {
    const speed = this.frame.width / 2400;
    const legs: number[] = [];
    for (let i = 2; i < points.length; i += 2) {
      const length = Math.hypot(points[i] - points[i - 2], points[i + 1] - points[i - 1]);
      legs.push(Math.min(1200, Math.max(160, length / speed)));
    }
    return legs;
  }

  private wake() {
    if (this.stopped || this.raf) return;
    this.raf = requestAnimationFrame(this.tick);
  }

  private readonly tick = (now: number) => {
    this.raf = 0;
    if (now - this.last >= FRAME_MS) {
      const dt = this.last ? now - this.last : 0;
      this.last = now;
      this.spawnEdge(now, Math.min(dt, MAX_STEP_MS));
      this.admit(now);
      if (this.viewDirty) this.paintBackground();
      this.draw(now, dt);
    }
    const busy =
      this.viewDirty ||
      this.flights.length > 0 ||
      this.pending.length > 0 ||
      this.originPulse > 0.02 ||
      this.lakePulse > 0.02 ||
      this.edgeMinute !== null;
    if (busy) this.wake();
    else this.last = 0;
  };

  /** Plays out the Cloudflare minute: every group's requests at its rate, near its data center, on to the lake if they go there. */
  private spawnEdge(now: number, dt: number) {
    const minute = this.edgeMinute;
    if (!minute || !dt || !this.frame.width) return;
    const speed = this.frame.width / 2400;
    minute.groups.forEach((group, i) => {
      this.edgeOwed[i] += (group.count * dt) / 60_000;
      if (this.edgeOwed[i] < 1) return;
      const colo = CLOUDFLARE_COLOS[group.colo];
      const at = this.coloAt(group.colo);
      if (!colo || !at) return;
      const [ex, ey] = at;
      const slot = EDGE_SLOT + EDGE_KINDS.indexOf(group.kind);
      if (this.hidden[slot]) {
        // Hidden: the requests are owed and forgotten, so showing the kind again does not burst.
        this.edgeOwed[i] -= Math.floor(this.edgeOwed[i]);
        return;
      }
      for (; this.edgeOwed[i] >= 1; this.edgeOwed[i]--) {
        if (this.flights.length >= MAX_FLIGHTS) continue;
        const [ux, uy] = project(this.frame, ...this.clientNear(colo[0], colo[1]));
        const points = [ux, uy, ex, ey];
        const legs = [Math.max(120, Math.hypot(ex - ux, ey - uy) / speed)];
        if (group.toLake) {
          const [lx, ly] = this.lake;
          points.push(lx, ly);
          legs.push(...this.legs([ex, ey, lx, ly]));
          this.lakePulse += 0.35;
        }
        // Spread over the frame, so a busy group does not leave in lockstep.
        this.flights.push({
          born: now - Math.random() * dt,
          points,
          legs,
          dwell: 20,
          inSlot: slot,
          outSlot: slot,
          colos: [],
        });
        // Cloudflare-served requests are many and cheap: a small nudge each, so a busy data center glows, not blots.
        this.pulses.set(group.colo, (this.pulses.get(group.colo) ?? 0) + 0.02);
      }
    });
  }

  /** A data center's point on the map, on land; null when it is unknown. Cached per frame. */
  private coloAt(code: string): [number, number] | null {
    let at = this.coloPoints.get(code);
    if (at === undefined) {
      const colo = CLOUDFLARE_COLOS[code];
      at = colo ? project(this.frame, ...onLand(colo[0], colo[1])) : null;
      this.coloPoints.set(code, at);
    }
    return at;
  }

  /**
   * Where to draw a client of a data center Cloudflare gives no location for: a random point of the region around
   * it, on populated land. A few tries, then the data center itself (moved onto the map's coast if it sits off it).
   */
  private clientNear(lat: number, lon: number): [number, number] {
    // Two standard deviations at most, so a rare far draw does not leave the cluster.
    const spread = () => Math.max(-2, Math.min(2, gauss()));
    for (let attempt = 0; attempt < LAND_TRIES; attempt++) {
      const la = lat + spread() * EDGE_SPREAD * 0.7;
      const lo = lon + spread() * EDGE_SPREAD;
      if (la < POPULATED_NORTH && la > POPULATED_SOUTH && isLand(la, lo)) return [la, lo];
    }
    return onLand(lat, lon);
  }

  private admit(now: number) {
    let kept = 0;
    for (const p of this.pending) {
      if (p.due > now) {
        this.pending[kept++] = p;
      } else if (this.flights.length < MAX_FLIGHTS) {
        this.flights.push({ ...p.flight, born: now });
        if (this.hidden[p.flight.inSlot] && this.hidden[p.flight.outSlot]) continue;
        for (const colo of p.flight.colos) this.pulses.set(colo, (this.pulses.get(colo) ?? 0) + 1);
        this.originPulse += 0.35;
      }
    }
    this.pending.length = kept;
  }

  /** Draws on `ctx` in map pixels from here on: the canvas's pixel ratio and the view's zoom. */
  private applyView(ctx: CanvasRenderingContext2D) {
    const { dpr, view, size } = this;
    const scale = dpr * view.scale;
    ctx.setTransform(scale, 0, 0, scale, dpr * view.x * size.width, dpr * view.y * size.height);
  }

  /**
   * How much bigger a mark (a request, a data center, our server) is drawn, in map pixels, than unzoomed: it grows on
   * screen with the square root of the zoom, so a zoomed map does not blot the marks into each other.
   */
  private get markScale() {
    return 1 / Math.sqrt(this.view.scale);
  }

  private paintBackground() {
    const { background, dpr, frame } = this;
    const ctx = background.getContext("2d");
    if (!ctx || !frame.width) return;
    this.viewDirty = false;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, background.width, background.height);
    this.applyView(ctx);
    const cell = frame.width / 360;
    const dot = Math.max(1 / (dpr * this.view.scale), cell * 0.42);
    // The land is a quiet field of dots under the traffic.
    ctx.globalAlpha = 0.55;
    ctx.fillStyle = this.palette.land;
    ctx.beginPath();
    const land = landPoints();
    for (let i = 0; i < land.length; i += 2) {
      const [x, y] = project(frame, land[i], land[i + 1]);
      ctx.rect(x - dot / 2, y - dot / 2, dot, dot);
    }
    ctx.fill();
    ctx.globalAlpha = 0.6;
    ctx.fillStyle = this.palette.edge;
    ctx.beginPath();
    const edgeDot = Math.max(1, cell * 0.5) * this.markScale;
    for (const [code] of colos()) {
      const at = this.coloAt(code);
      if (!at) continue;
      const [x, y] = at;
      ctx.rect(x - edgeDot / 2, y - edgeDot / 2, edgeDot, edgeDot);
    }
    ctx.fill();
    ctx.globalAlpha = 1;
  }

  private draw(now: number, dt: number) {
    const { ctx, palette } = this;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, this.canvas.width, this.canvas.height);
    this.applyView(ctx);
    const decay = dt ? 0.5 ** (dt / PULSE_HALF_LIFE_MS) : 1;
    const mark = this.markScale;
    // Marks are sized from the cell, so they shrink in map pixels as the map zooms and grow only gently on screen.
    const cell = (this.frame.width / 360) * mark;
    const head = Math.max(1.5 * mark, cell * 0.9);

    // Trails and heads, one path per color slot.
    const trails = Array.from({ length: SLOTS }, () => new Path2D());
    const heads = Array.from({ length: SLOTS }, () => new Path2D());
    const clients = new Path2D();
    let kept = 0;
    for (const f of this.flights) {
      const age = now - f.born;
      const { points, legs } = f;
      const travel = (f.travel ??= legs.reduce((sum, leg) => sum + leg, 0));
      if (age >= (this.still ? STILL_MS : 2 * travel + f.dwell)) continue;
      this.flights[kept++] = f;
      const { hidden } = this;
      if (hidden[f.inSlot] && hidden[f.outSlot]) continue;
      clients.rect(points[0] - head / 2, points[1] - head / 2, head, head);
      if (this.still) {
        // Nothing travels: the whole way, drawn still, until it is gone, in the response's color unless it is hidden.
        const stillSlot = hidden[f.outSlot] ? f.inSlot : f.outSlot;
        for (let i = 0; i < legs.length; i++) {
          const a = 2 * i;
          this.trail(trails[stillSlot], points[a], points[a + 1], points[a + 2], points[a + 3], 0, 1);
        }
        continue;
      }
      // Where the trip is: in over the legs, waiting at the last stop, then back over the same legs in reverse.
      let t = age;
      let leg = -1;
      let back = false;
      if (t < travel) {
        leg = 0;
        while (t >= legs[leg]) t -= legs[leg++];
      } else if ((t -= travel) >= f.dwell) {
        t -= f.dwell;
        back = true;
        leg = legs.length - 1;
        while (t >= legs[leg]) t -= legs[leg--];
      }
      if (leg < 0) continue;
      // From stop `a` to the next one, or back from it.
      const a = 2 * leg;
      const from = back ? a + 2 : a;
      const to = back ? a : a + 2;
      const slot = back ? f.outSlot : f.inSlot;
      if (hidden[slot]) continue;
      const p = t / legs[leg];
      this.trail(trails[slot], points[from], points[from + 1], points[to], points[to + 1], Math.max(0, p - TRAIL), p);
      heads[slot].rect(this.endX - head / 2, this.endY - head / 2, head, head);
    }
    this.flights.length = kept;

    const colors = [
      palette.request,
      palette.ok,
      palette.clientError,
      palette.serverError,
      palette.apiCache,
      palette.website,
      palette.assets,
      palette.other,
      palette.lake,
    ];
    ctx.globalAlpha = 0.3;
    ctx.fillStyle = palette.request;
    ctx.fill(clients);
    ctx.lineCap = "round";
    ctx.lineWidth = Math.max(mark, cell * 0.35);
    for (let i = 0; i < SLOTS; i++) {
      ctx.globalAlpha = this.still ? 0.35 : 0.55;
      ctx.strokeStyle = colors[i];
      ctx.stroke(trails[i]);
      ctx.globalAlpha = 1;
      ctx.fillStyle = colors[i];
      ctx.fill(heads[i]);
    }

    // Data centers that just took a request, sized by how many.
    ctx.fillStyle = palette.edge;
    for (const [colo, energy] of this.pulses) {
      const next = energy * decay;
      if (next < 0.05) {
        this.pulses.delete(colo);
        continue;
      }
      this.pulses.set(colo, next);
      const at = this.coloAt(colo);
      if (!at) continue;
      const [x, y] = at;
      ctx.globalAlpha = Math.min(0.6, 0.2 + next * 0.1);
      ctx.beginPath();
      ctx.arc(x, y, cell * (0.6 + Math.min(next, 3) * 0.3), 0, Math.PI * 2);
      ctx.fill();
    }

    this.originPulse = Math.min(this.originPulse * decay, 12);
    this.lakePulse = Math.min(this.lakePulse * decay, 12);
    if (!this.hidden[LAKE_SLOT]) this.drawDestination(this.lake, palette.lake, this.lakePulse, cell, mark);
    if (!this.originHidden) this.drawDestination(this.origin, palette.origin, this.originPulse, cell, mark);
    ctx.globalAlpha = 1;
  }

  /** Our server or the data lake: a dot with a ring that swells with the traffic. */
  private drawDestination([x, y]: [number, number], color: string, pulse: number, cell: number, mark: number) {
    const { ctx } = this;
    ctx.globalAlpha = 1;
    ctx.fillStyle = color;
    ctx.beginPath();
    ctx.arc(x, y, cell * 1.3, 0, Math.PI * 2);
    ctx.fill();
    ctx.globalAlpha = Math.min(0.8, 0.2 + pulse * 0.08);
    ctx.strokeStyle = color;
    ctx.lineWidth = Math.max(mark, cell * 0.4);
    ctx.beginPath();
    ctx.arc(x, y, cell * (2.2 + pulse * 0.35), 0, Math.PI * 2);
    ctx.stroke();
  }

  /**
   * Adds the stretch `from`..`to` (0 to 1) of the arc from (x0, y0) to (x1, y1) to `path`, and leaves its end in
   * `endX`/`endY`. The arc is quadratic, its control point above the midpoint by a fifth of the distance. Runs for
   * every trip every frame, so it allocates nothing.
   */
  private trail(path: Path2D, x0: number, y0: number, x1: number, y1: number, from: number, to: number) {
    const cx = (x0 + x1) / 2;
    const cy = (y0 + y1) / 2 - Math.hypot(x1 - x0, y1 - y0) * 0.2;
    for (let s = 0; s <= TRAIL_STEPS; s++) {
      const t = from + ((to - from) * s) / TRAIL_STEPS;
      const u = 1 - t;
      const x = u * u * x0 + 2 * u * t * cx + t * t * x1;
      const y = u * u * y0 + 2 * u * t * cy + t * t * y1;
      if (s === 0) path.moveTo(x, y);
      else path.lineTo(x, y);
      this.endX = x;
      this.endY = y;
    }
  }

  /** The end of the last `trail`. */
  private endX = 0;
  private endY = 0;
}

// Blood running down a wall, as one-dimensional flow along each stream's path.
// A stream is a bead that pulls a wet trail behind it: the bead sticks until
// enough blood feeds it, slips, and thins the trail it leaves. Lengths are CSS
// pixels and times are seconds.

const ROW = 3;
const TOP = -30;
const STEP = 1 / 240;
/** Cross-section of a trail over its half-width squared. */
const SECTION = 0.46;
/** Volume of a bead over its half-width cubed. */
const BEAD = 2.3;
const TRAIL_SPEED = 62;
const BEAD_SPEED = 44;
const BEAD_TIP_SAMPLES = 18;

/** Floats per vertex: x, y, centre or edge, half-width, thickness, kind. */
export const VERTEX_FLOATS = 6;
export const KIND_STREAM = 0;
export const KIND_POOL = 1;

function random(seed: number) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function noise1(x: number, seed: number) {
  const hash = (n: number) => {
    const s = Math.sin(n * 127.1 + seed * 311.7) * 43758.5453;
    return (s - Math.floor(s)) * 2 - 1;
  };
  const i = Math.floor(x);
  const f = x - i;
  const s = f * f * f * (f * (f * 6 - 15) + 10);
  return hash(i) * (1 - s) + hash(i + 1) * s;
}

const smoothstep = (a: number, b: number, x: number) => {
  const t = Math.max(0, Math.min(1, (x - a) / (b - a)));
  return t * t * (3 - 2 * t);
};

interface Stream {
  seed: number;
  /** Half-width the source feeds at full flow. */
  size: number;
  start: number;
  /** How long the first pour lasts. */
  pour: number;
  nextPulse: number;
  pulseEnd: number;
  pulse: number;
  path: Float32Array;
  area: Float32Array;
  /** Widest the trail has been: a contact line stays put as the film thins. */
  wetted: Float32Array;
  /** Root of the cross-section too thin to move: blood holds its shape until pushed. */
  yields: Float32Array;
  /** How the wall and the pool's edge widen the trail, row by row. */
  spread: Float32Array;
  /** 0 behind the page's text, 1 at the sides. */
  flank: number;
  front: number;
  bead: number;
}

export class BloodFlow {
  private streams: Stream[] = [];
  private rows = 0;
  private time = 0;
  private debt = 0;
  private rand = random(1);
  private scale = 1;
  private poolSeed = 0;
  vertices = new Float32Array(0);
  strips: { first: number; count: number }[] = [];

  constructor(
    private width: number,
    private height: number,
  ) {
    this.reset(width, height);
  }

  reset(width: number, height: number, seed = 7) {
    this.width = width;
    this.height = height;
    this.time = 0;
    this.debt = 0;
    this.rand = random(seed);
    this.poolSeed = seed;
    this.scale = Math.max(0.72, Math.min(1.35, width / 1440));
    this.rows = Math.ceil((height - TOP + 80) / ROW);
    this.streams = [];

    let x = -10 * this.scale;
    while (x < width + 20) {
      this.streams.push(this.spawn(x));
      const cluster = this.rand() < 0.36;
      x += (cluster ? 16 + this.rand() * 18 : 44 + this.rand() * 74) * this.scale;
    }
    this.joinPaths();
    const poolVertices = (Math.ceil(width / 6) + 3) * 2;
    const streamVertices = (this.rows + BEAD_TIP_SAMPLES + 2) * 2;
    this.vertices = new Float32Array((poolVertices + streamVertices * this.streams.length) * VERTEX_FLOATS);
  }

  private spawn(x: number): Stream {
    const r = this.rand;
    const seed = r() * 1000;
    const flank = smoothstep(0.12, 0.44, Math.abs(x / this.width - 0.5));
    const kind = r();
    const size =
      (kind < 0.42 ? 2.6 + r() * 2.2 : kind < 0.84 ? 5 + r() * 3.6 : 9 + r() * 4) * this.scale * (0.78 + 0.22 * flank);
    const path = new Float32Array(this.rows);
    const wander = (7 + r() * 13) * this.scale;
    for (let i = 0; i < this.rows; i++) {
      const y = i * ROW;
      const settle = smoothstep(0, 140, y);
      path[i] =
        x +
        settle * (noise1(y / 310, seed) * wander + noise1(y / 96, seed + 3) * wander * 0.24 + noise1(y / 31, seed + 5) * 1.1);
    }
    const yields = new Float32Array(this.rows);
    const spread = new Float32Array(this.rows);
    for (let i = 0; i < this.rows; i++) {
      const hold = size * (0.66 + 0.2 * noise1((i * ROW) / 40, seed + 31) + 0.1 * noise1((i * ROW) / 13, seed + 33));
      yields[i] = Math.sqrt(SECTION) * hold;
      const y = TOP + i * ROW;
      spread[i] =
        (1 + 0.1 * noise1(y / 17, seed + 21) + 0.03 * noise1(y / 8, seed + 23)) *
        (1 + 0.85 * Math.exp(-Math.max(0, y) / (34 * this.scale)));
    }
    return {
      seed,
      size,
      start: 0.12 + r() ** 1.8 * 2.4,
      pour: (0.9 + r() * 2.6) * (0.45 + 0.55 * flank),
      nextPulse: 6 + r() * 14,
      pulseEnd: 0,
      pulse: 0,
      path,
      area: new Float32Array(this.rows),
      wetted: new Float32Array(this.rows),
      yields,
      spread,
      flank,
      front: 0,
      bead: 0,
    };
  }

  /** Streams that wander close enough touch, and from there run as one. */
  private joinPaths() {
    for (let j = 1; j < this.streams.length; j++) {
      const left = this.streams[j - 1];
      const own = this.streams[j];
      let pull = 0;
      for (let i = 50; i < this.rows; i++) {
        const gap = own.path[i] - left.path[i];
        const reach = (left.size + own.size) * 1.15;
        if (pull > 0 || gap < reach) pull = Math.min(1, pull + ROW / 90);
        own.path[i] -= gap * smoothstep(0, 1, pull);
      }
    }
  }

  advance(dt: number) {
    this.debt = Math.min(this.debt + dt, 0.1);
    while (this.debt >= STEP) {
      this.debt -= STEP;
      this.time += STEP;
      for (const s of this.streams) this.step(s);
    }
  }

  /** Runs ahead without drawing, for a page that opens already bleeding. */
  settle(seconds: number) {
    for (let t = 0; t < seconds; t += 0.05) this.advance(0.05);
  }

  private step(s: Stream) {
    const t = this.time - s.start;
    if (t <= 0) return;
    if (s.front === 0) this.breakOut(s);

    const pour = smoothstep(0, 0.5, t) * (1 - smoothstep(s.pour, s.pour + 2.4, t));
    if (t > s.nextPulse) {
      s.pulse = (0.6 + this.rand() * 0.4) * (0.4 + 0.6 * s.flank);
      s.pulseEnd = t + 0.8 + this.rand() * 1.6;
      s.nextPulse = s.pulseEnd + 9 + this.rand() * 20;
    }
    const pulse = t < s.pulseEnd ? s.pulse * smoothstep(0, 0.4, s.pulseEnd - t) : 0;
    const fed = s.size * Math.max(pour, pulse, 0.5);
    s.area[0] += (SECTION * fed * fed - s.area[0]) * 0.03;

    const last = Math.min(this.rows - 1, Math.floor(s.front / ROW));
    let into = TRAIL_SPEED * s.area[0] * Math.max(0, Math.sqrt(s.area[0]) - s.yields[0]);
    for (let i = 1; i <= last; i++) {
      const a = s.area[i];
      const out = Math.min(TRAIL_SPEED * a * Math.max(0, Math.sqrt(a) - s.yields[i]), (a * ROW * 0.9) / STEP);
      s.area[i] = a + ((into - out) * STEP) / ROW;
      into = out;
      const half = Math.sqrt(s.area[i] / SECTION);
      s.wetted[i] = Math.max(half, s.wetted[i] - s.wetted[i] * 0.02 * STEP);
    }
    if (last >= this.rows - 1) return;

    s.bead += into * STEP;
    const radius = Math.cbrt(s.bead / BEAD);
    // The wall holds a bead below this size, more in some places than others.
    // Behind the page's text it holds hard, so streams there stop above the copy.
    const behindText = (1 - s.flank) * smoothstep(0.12, 0.34, (s.front + TOP) / this.height);
    const grip = s.size * (0.84 + 0.36 * noise1(s.front / 46, s.seed + 11)) * (1 + 1.6 * behindText);
    const speed = Math.min(520, BEAD_SPEED * Math.max(0, radius - grip) + 0.4);
    const moved = speed * STEP;
    const left = radius * 0.7;
    const laid = Math.min(SECTION * left * left, (s.bead * 0.5) / Math.max(moved, 1e-6));
    s.bead -= laid * moved;
    s.front += moved;
    const reached = Math.min(this.rows - 1, Math.floor(s.front / ROW));
    for (let i = last + 1; i <= reached; i++) {
      s.area[i] = laid;
      s.wetted[i] = left;
    }
  }

  /** A stream starts as a swelling on the pool's edge, not behind it. */
  private breakOut(s: Stream) {
    s.front = this.poolDepth(s.path[0]) - TOP - s.size * 0.6;
    s.bead = BEAD * (s.size * 1.2) ** 3;
    const half = s.size * 0.8;
    for (let i = 0; i * ROW <= s.front; i++) {
      s.area[i] = SECTION * half * half;
      s.wetted[i] = half;
    }
  }

  private poolDepth(x: number) {
    const u = x / this.scale;
    const swell = 0.5 + 0.5 * noise1(u / 205, this.poolSeed);
    const flank = smoothstep(0.1, 0.5, Math.abs(x / this.width - 0.5));
    const depth =
      9 + swell * swell * (34 + 40 * flank) + 6 * noise1(u / 58, this.poolSeed + 2) + 2 * noise1(u / 21, this.poolSeed + 4);
    const spread = 1 - Math.exp(-this.time * 2.4);
    const creep = 1 + 0.16 * (1 - Math.exp(-this.time / 25));
    return Math.max(3, depth * this.scale * spread * creep - 5 * (1 - spread));
  }

  /** Writes the triangle strips the renderer draws, one per stream and pool. */
  build() {
    this.strips = [];
    let v = 0;
    const out = this.vertices;
    const put = (x: number, y: number, a: number, b: number, thickness: number, kind: number) => {
      const o = v++ * VERTEX_FLOATS;
      out[o] = x;
      out[o + 1] = y;
      out[o + 2] = a;
      out[o + 3] = b;
      out[o + 4] = thickness;
      out[o + 5] = kind;
    };

    for (let i = 0, n = Math.ceil(this.width / 6) + 1; i <= n; i++) {
      const x = i * 6;
      const edge = this.poolDepth(x);
      const thickness = Math.min(edge * 0.4, 2.4 * this.scale + 0.07 * edge);
      put(x, -12, edge, 0, thickness, KIND_POOL);
      put(x, edge * 2.3 + 12, edge, 0, thickness, KIND_POOL);
    }
    this.strips.push({ first: 0, count: v });

    for (const s of this.streams) {
      if (s.front < 6) continue;
      const first = v;
      const radius = Math.cbrt(s.bead / BEAD);
      const tail = radius * 5.5;
      const row = (d: number) => {
        const mix = (a: Float32Array, distance: number) => {
          const at = Math.min(this.rows - 1.001, Math.max(0, distance / ROW));
          const i = Math.floor(at);
          return a[i] + (a[i + 1] - a[i]) * (at - i);
        };
        const y = TOP + d;
        const settled = Math.min(d, Math.max(0, s.front - radius));
        const trail = Math.max(0.6, mix(s.wetted, settled)) * mix(s.spread, d);
        const film = (0.75 * mix(s.area, settled)) / trail;
        const behind = s.front - d;
        const tip = radius * 1.15;
        const round = behind < tip ? Math.sqrt(Math.max(0, 1 - (1 - behind / tip) ** 2)) : 1;
        const swollen = Math.exp(-(((Math.max(0, behind - tip) / tail) * 1.9) ** 2));
        const half = (trail + Math.max(0, radius - trail) * swollen) * Math.max(round, 0.04);
        const thick = Math.hypot(film, radius * 0.48 * swollen) * round;
        const cx = mix(s.path, d);
        const reach = half * 2.4 + 2;
        put(cx - reach, y, cx, half, thick, KIND_STREAM);
        put(cx + reach, y, cx, half, thick, KIND_STREAM);
      };
      const end = Math.min(s.front, (this.rows - 1) * ROW);
      const fine = s.front - radius * 1.15;
      for (let d = 0; d < Math.min(fine, end); d += ROW) row(d);
      if (fine < end) {
        for (let i = 0; i <= BEAD_TIP_SAMPLES; i++) {
          row(fine + (s.front - fine) * Math.sin((i / BEAD_TIP_SAMPLES) * Math.PI * 0.5));
        }
      }
      this.strips.push({ first, count: v - first });
    }
    return v;
  }
}

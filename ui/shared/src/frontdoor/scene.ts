/* The picture behind the sign-in card: the enclosure's wall. Loose points drift
 * outside; some cross the wall, which lights where they pass, and take their place in a
 * connected globe within. It is decoration only: it knows nothing of the sign-in but the
 * mood it is told, nothing waits for it, and a page without it works the same.
 *
 * It draws in the tokens' colours, holds still when the person asks for less motion,
 * stops while the tab is hidden, and draws less on a computer that cannot keep up. */

export type Mood = 'idle' | 'checking' | 'open';

interface Slot { x: number; y: number; z: number; fill: number; accent: boolean; leaving: boolean }
interface Segment { at: number; length: number; lit: number }
interface Point {
  x: number; y: number; vx: number; vy: number; size: number; square: boolean;
  state: 'loose' | 'crossing' | 'settling'; wait: number; speed: number; t: number;
  fromX: number; fromY: number; to: number;
}
interface Ripple { x: number; y: number; t: number }

const TAU = Math.PI * 2;
const SLOTS = 150;
const between = (a: number, b: number) => a + Math.random() * (b - a);
const toward = (from: number, to: number, share: number) => from + (to - from) * Math.min(1, share);

/** `#rrggbb` as `r,g,b`, or the brand red when a token holds anything else. */
export function rgb(hex: string): string {
  const m = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(hex.trim());
  return m ? `${parseInt(m[1], 16)},${parseInt(m[2], 16)},${parseInt(m[3], 16)}` : '202,29,37';
}

/** How much detail to draw after a frame that took `ms`, averaged: less when frames are
 *  slow, never more again, so the picture cannot flicker between the two. */
export function detailFor(detail: number, averageMs: number): number {
  return averageMs > 26 && detail < 2 ? detail + 1 : detail;
}

export class Scene {
  private readonly canvas: HTMLCanvasElement;
  private readonly around: HTMLElement;
  private readonly still: boolean;
  private readonly x: CanvasRenderingContext2D | null;
  private readonly slots: Slot[] = [];
  private readonly links: [number, number][] = [];
  private readonly wall: Segment[] = [];
  private points: Point[] = [];
  private ripples: Ripple[] = [];
  private w = 0; private h = 0; private cx = 0; private cy = 0;
  private base = 0; private r = 0; private narrow = false;
  private mood: Mood = 'idle';
  private clock = 0; private spin = 0; private sweep = 0; private opened = 0;
  private flash = 0; private kick = 0;
  private leanX = 0; private leanY = 0; private aimX = 0; private aimY = 0;
  private accent = '202,29,37'; private ink = '170,180,198';
  private raf = 0; private last = 0; private average = 16; private frames = 0; private detail = 0;
  private readonly undo: (() => void)[] = [];

  /** Draw on `canvas`, centred on the element `around`; `still` draws one quiet frame. */
  constructor(canvas: HTMLCanvasElement, around: HTMLElement, still: boolean) {
    this.canvas = canvas;
    this.around = around;
    this.still = still;
    this.x = canvas.getContext('2d');
    this.build();
    this.recolour();
    this.measure();
    const on = (target: EventTarget, type: string, fn: (e: Event) => void) => {
      target.addEventListener(type, fn, { passive: true });
      this.undo.push(() => target.removeEventListener(type, fn));
    };
    on(window, 'resize', () => this.measure());
    on(window, 'mg-mode', () => this.recolour());
    if (!still) {
      on(window, 'pointermove', (e) => {
        const p = e as PointerEvent;
        this.aimX = p.clientX / this.w - 0.5;
        this.aimY = p.clientY / this.h - 0.5;
      });
      on(window, 'pointerdown', (e) => {
        const p = e as PointerEvent;
        if (this.ripples.length < 4) this.ripples.push({ x: p.clientX, y: p.clientY, t: 0 });
      });
      on(document, 'visibilitychange', () => (document.hidden ? this.pause() : this.play()));
      this.play();
    }
  }

  /** What the sign-in is doing. */
  setMood(mood: Mood): void {
    this.mood = mood;
    this.clock = 0;
    if (this.still) this.draw(0);
  }

  /** A refusal: the whole wall lights and closes in for a moment. */
  refuse(): void {
    this.flash = 1;
  }

  /** A key was pressed: the wall brightens. */
  touch(): void {
    this.kick = 1;
  }

  destroy(): void {
    this.pause();
    this.undo.forEach((fn) => fn());
  }

  private play(): void {
    if (this.raf || document.hidden) return;
    this.last = performance.now();
    const step = (now: number) => {
      this.raf = requestAnimationFrame(step);
      const ms = now - this.last;
      this.last = now;
      this.pace(ms);
      this.draw(Math.min(0.05, ms / 1000));
    };
    this.raf = requestAnimationFrame(step);
  }

  private pause(): void {
    cancelAnimationFrame(this.raf);
    this.raf = 0;
  }

  private pace(ms: number): void {
    // A gap this long is a tab coming back, not a slow frame.
    if (ms > 250) return;
    this.average += (ms - this.average) * 0.05;
    if (++this.frames < 90) return;
    this.frames = 0;
    const detail = detailFor(this.detail, this.average);
    if (detail !== this.detail) {
      this.detail = detail;
      this.average = 16;
      this.measure();
    }
  }

  private build(): void {
    for (let i = 0; i < SLOTS; i++) {
      const y = 1 - (2 * (i + 0.5)) / SLOTS;
      const ring = Math.sqrt(1 - y * y);
      const a = i * 2.399963; // the golden angle spaces points evenly on a sphere
      const fill = this.still || i % 3 !== 0 ? 1 : 0;
      this.slots.push({ x: Math.cos(a) * ring, y, z: Math.sin(a) * ring, fill, accent: i % 7 === 0, leaving: false });
    }
    this.slots.forEach((a, i) => {
      this.slots
        .map((b, j): [number, number] => [j, (a.x - b.x) ** 2 + (a.y - b.y) ** 2 + (a.z - b.z) ** 2])
        .filter(([j]) => j !== i)
        .sort((p, q) => p[1] - q[1])
        .slice(0, 4)
        .forEach(([j]) => {
          if (i < j) this.links.push([i, j]);
        });
    });
    for (let at = 0; at < TAU - 0.02; ) {
      const length = Math.min(0.1 + 0.22 * (0.5 + 0.5 * Math.sin(at * 5.3)), TAU - at);
      this.wall.push({ at, length, lit: 0 });
      at += length + 0.035;
    }
  }

  private recolour(): void {
    const style = getComputedStyle(this.canvas);
    this.accent = rgb(style.getPropertyValue('--accent'));
    this.ink = document.documentElement.classList.contains('mode-light') ? '58,66,82' : '170,180,198';
    if (this.still && this.w) this.draw(0);
  }

  /** Fit the window and the card; called when either changes size. */
  measure(): void {
    const density = this.detail > 0 ? 1 : Math.min(window.devicePixelRatio || 1, 2);
    this.w = window.innerWidth;
    this.h = window.innerHeight;
    this.canvas.width = Math.round(this.w * density);
    this.canvas.height = Math.round(this.h * density);
    this.x?.setTransform(density, 0, 0, density, 0, 0);
    this.narrow = this.w <= 900;
    const box = this.around.getBoundingClientRect();
    this.cx = box.left + box.width / 2;
    this.cy = box.top + box.height / 2 + (this.narrow ? 24 : 0);
    this.base = this.narrow ? Math.max(this.w * 0.56, 300) : Math.min(box.width * 0.53, this.h * 0.47);
    if (!this.r) this.r = this.base;
    // The card changes size with every view: the points already drifting stay.
    const many = Math.floor((this.narrow ? 50 : 120) / (this.detail + 1));
    this.points.length = Math.min(this.points.length, many);
    while (this.points.length < many) this.points.push(this.loose(true));
    if (this.still) this.draw(0);
  }

  private loose(first: boolean): Point {
    const wide = this.narrow ? between(0, this.w) : between(-40, this.cx - this.base * 0.7);
    return {
      x: first || this.narrow ? wide : between(-60, -10),
      y: between(0, this.h),
      vx: between(-4, 10), vy: between(-7, 7),
      size: between(0.4, 1), square: Math.random() < 0.35,
      state: 'loose', wait: first ? between(0.5, 16) : between(1, 9),
      speed: 20, t: 0, fromX: 0, fromY: 0, to: 0,
    };
  }

  private project(s: Slot): [number, number, number] {
    const a = this.spin * 0.55 + this.leanX * 0.5;
    const b = 0.35 + this.leanY * 0.4;
    const x = s.x * Math.cos(a) + s.z * Math.sin(a);
    const z = -s.x * Math.sin(a) + s.z * Math.cos(a);
    const y = s.y * Math.cos(b) - z * Math.sin(b);
    const near = s.y * Math.sin(b) + z * Math.cos(b);
    const f = (this.r * 0.79 * 1.5) / (1.9 - near * 0.55);
    return [this.cx + x * f, this.cy + y * f, near];
  }

  /** A place in the globe for a point that has crossed: an empty one, or one whose
   *  holder is leaving. */
  private place(): number {
    let free = this.slots.flatMap((s, i) => (s.fill === 0 ? [i] : []));
    if (free.length === 0) {
      for (let i = 0; i < 24; i++) this.slots[Math.floor(Math.random() * SLOTS)].leaving = true;
      free = this.slots.flatMap((s, i) => (s.leaving ? [i] : []));
    }
    return free[Math.floor(Math.random() * free.length)];
  }

  private draw(dt: number): void {
    const x = this.x;
    if (!x) return;
    x.clearRect(0, 0, this.w, this.h);
    const open = this.mood === 'open';
    const colour = (accent: boolean, alpha: number) => `rgba(${accent ? this.accent : this.ink},${alpha})`;
    this.clock += dt;
    this.leanX = toward(this.leanX, this.aimX, dt * 3);
    this.leanY = toward(this.leanY, this.aimY, dt * 3);
    this.spin += dt * 0.16 * (this.mood === 'checking' ? 5 : 1);
    this.sweep = toward(this.sweep, this.mood === 'checking' ? 1 : 0, dt * 4);
    this.flash = Math.max(0, this.flash - dt * 1.4);
    this.kick = Math.max(0, this.kick - dt * 3);
    this.opened = toward(this.opened, open ? 1 : 0, dt * 4);
    const far = Math.hypot(Math.max(this.cx, this.w - this.cx), Math.max(this.cy, this.h - this.cy)) * 1.25;
    this.r = this.base + (far - this.base) * this.opened ** 2 - this.base * 0.03 * this.flash;

    const at = this.slots.map((s) => this.project(s));
    if (this.detail < 2) {
      x.lineWidth = 1;
      for (const [i, j] of this.links) {
        const fill = Math.min(this.slots[i].fill, this.slots[j].fill);
        if (fill < 0.05) continue;
        const depth = (at[i][2] + at[j][2] + 2) / 4;
        x.strokeStyle = colour(this.slots[i].accent || this.slots[j].accent, fill * (0.05 + 0.3 * depth) * (1 - this.opened * 0.5));
        x.beginPath();
        x.moveTo(at[i][0], at[i][1]);
        x.lineTo(at[j][0], at[j][1]);
        x.stroke();
      }
    }
    this.slots.forEach((s, i) => {
      if (s.leaving) {
        s.fill = Math.max(0, s.fill - dt * 0.5);
        if (s.fill === 0) s.leaving = false;
      }
      if (s.fill === 0) return;
      const depth = (at[i][2] + 1) / 2;
      const size = 1.1 + depth * 2.1;
      x.fillStyle = colour(s.accent, s.fill * (0.18 + 0.75 * depth));
      x.fillRect(at[i][0] - size / 2, at[i][1] - size / 2, size, size);
    });

    this.drawWall(x, dt, colour, open);
    this.drawPoints(x, dt, colour, open, at);

    this.ripples = this.ripples.filter((r) => (r.t += dt) < 1);
    x.lineWidth = 1;
    for (const r of this.ripples) {
      x.strokeStyle = colour(true, (1 - r.t) * 0.4);
      x.beginPath();
      x.arc(r.x, r.y, (1 - (1 - r.t) ** 3) * 150, 0, TAU);
      x.stroke();
    }
  }

  private drawWall(
    x: CanvasRenderingContext2D, dt: number, colour: (a: boolean, alpha: number) => string, open: boolean,
  ): void {
    const { cx, cy, r } = this;
    const strength = 0.9 - this.opened * 0.6;
    x.lineCap = 'butt';
    x.lineWidth = this.narrow ? 7 : 10;
    for (const s of this.wall) {
      s.lit = Math.max(0, s.lit - dt * 1.1);
      const from = s.at + this.spin * 0.32;
      const sweep = this.sweep * Math.max(0, Math.cos(from - this.clock * 6)) ** 6;
      const lit = s.lit > 0.02 || sweep > 0.1 || this.flash > 0.05 || open;
      const alpha = 0.26 + s.lit * 0.7 + sweep * 0.8 + this.flash * 0.7 + this.kick * 0.15 + this.opened * 0.3;
      const gap = this.opened * 0.25 * s.length;
      x.strokeStyle = colour(lit, Math.min(1, alpha * strength));
      x.beginPath();
      x.arc(cx, cy, r, from + gap, from + s.length - gap);
      x.stroke();
    }
    x.lineWidth = 1;
    x.strokeStyle = colour(false, 0.16 * strength);
    x.beginPath();
    x.arc(cx, cy, Math.max(0, r - 14), 0, TAU);
    x.stroke();
    for (let i = 0; i < 180; i++) {
      const a = (i / 180) * TAU - this.spin * 0.14;
      const major = i % 15 === 0;
      const length = major ? 13 : i % 5 === 0 ? 8 : 4;
      x.strokeStyle = colour(i % 45 === 0, (major ? 0.42 : 0.2) * strength);
      x.beginPath();
      x.moveTo(cx + Math.cos(a) * (r + 13), cy + Math.sin(a) * (r + 13));
      x.lineTo(cx + Math.cos(a) * (r + 13 + length), cy + Math.sin(a) * (r + 13 + length));
      x.stroke();
    }
  }

  private drawPoints(
    x: CanvasRenderingContext2D, dt: number, colour: (a: boolean, alpha: number) => string, open: boolean,
    at: [number, number, number][],
  ): void {
    this.points.forEach((p, index) => {
      const dx = this.cx - p.x;
      const dy = this.cy - p.y;
      const d = Math.hypot(dx, dy) || 1;
      if (p.state === 'loose') {
        p.wait -= dt * (this.kick > 0.3 ? 2.5 : 1);
        p.x += p.vx * dt * p.size;
        p.y += p.vy * dt * p.size;
        if (p.wait < 0 && !open && !this.still) p.state = 'crossing';
        if (d < this.r + 34) {
          p.x -= (dx / d) * 40 * dt;
          p.y -= (dy / d) * 40 * dt;
        }
      } else if (p.state === 'crossing') {
        p.speed = Math.min(p.speed + dt * 150, 260);
        const curve = 0.32 * Math.sin(p.size * 40);
        p.x += (dx / d - (dy / d) * curve) * p.speed * dt;
        p.y += (dy / d + (dx / d) * curve) * p.speed * dt;
        if (d < this.r + 4) {
          const a = (((Math.atan2(p.y - this.cy, p.x - this.cx) - this.spin * 0.32) % TAU) + TAU) % TAU;
          const segment = this.wall.find((s) => a >= s.at && a <= s.at + s.length + 0.036);
          if (segment) segment.lit = 1;
          Object.assign(p, { state: 'settling', t: 0, fromX: p.x, fromY: p.y, to: this.place() });
        }
      } else {
        p.t += dt * 1.5;
        const e = 1 - (1 - Math.min(p.t, 1)) ** 3;
        p.x = p.fromX + (at[p.to][0] - p.fromX) * e;
        p.y = p.fromY + (at[p.to][1] - p.fromY) * e;
        if (p.t >= 1) {
          this.slots[p.to].fill = 1;
          this.slots[p.to].leaving = false;
          this.points[index] = this.loose(false);
          return;
        }
      }
      const moving = p.state !== 'loose';
      const shown = 1 - this.opened;
      if (moving) {
        const tail = p.state === 'crossing' ? p.speed * 0.13 : 14;
        x.strokeStyle = colour(true, 0.35 * shown);
        x.lineWidth = 1;
        x.beginPath();
        x.moveTo(p.x, p.y);
        x.lineTo(p.x - (dx / d) * tail, p.y - (dy / d) * tail);
        x.stroke();
      }
      x.fillStyle = colour(moving, (moving ? 0.95 : 0.2 + 0.4 * p.size) * shown);
      const size = 1.2 + p.size * 1.9;
      if (p.square) x.fillRect(p.x - size / 2, p.y - size / 2, size, size);
      else {
        x.beginPath();
        x.arc(p.x, p.y, size / 2, 0, TAU);
        x.fill();
      }
    });
  }
}

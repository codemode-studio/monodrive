// Blood mode: which architecture the site shows, and the blood behind it.

import { BloodFlow } from "./blood-flow";
import { createBloodRenderer } from "./blood-renderer";
import { reducedMotion } from "./spring";

export type Arch = "gpui" | "blood";

const STORAGE_KEY = "monodrive-arch";

export function currentArch(): Arch {
  return document.documentElement.dataset.arch === "blood" ? "blood" : "gpui";
}

export function setArch(arch: Arch, opts: { animate?: boolean; syncUrl?: boolean } = {}) {
  const { animate = true, syncUrl = true } = opts;
  const prev = currentArch();
  document.documentElement.dataset.arch = arch;
  try {
    localStorage.setItem(STORAGE_KEY, arch);
  } catch {
    // Storage may be blocked in private contexts.
  }

  const iconLink = document.querySelector<HTMLLinkElement>('link[rel="icon"]');
  if (iconLink) {
    iconLink.href = arch === "blood" ? "/blood-logo.svg" : "/logo.svg";
  }

  if (syncUrl) {
    const url = new URL(location.href);
    if (url.pathname.startsWith("/download")) {
      if (arch === "blood") url.searchParams.set("channel", "blood");
    } else if (arch === "blood") {
      url.searchParams.set("arch", "blood");
    } else {
      url.searchParams.delete("arch");
    }
    history.replaceState(null, "", url);
  }

  window.dispatchEvent(
    new CustomEvent("monodrive:arch", {
      detail: { arch, prev, animate },
    }),
  );
}

/** Seconds of flow a page that opens in Blood mode has already had. */
const ALREADY_RUN = 8;
const FADE_OUT = 420;
const MAX_PIXELS = 3_200_000;

export function initBloodSurface() {
  const canvas = document.querySelector<HTMLCanvasElement>("[data-blood-canvas]");
  if (!canvas) return;
  const still = reducedMotion();
  const flow = new BloodFlow(innerWidth, innerHeight);
  let renderer: ReturnType<typeof createBloodRenderer> | undefined;
  let running = currentArch() === "blood";
  let request = 0;
  let last = 0;
  let stopTimer = 0;

  const measure = () => {
    const width = innerWidth;
    const height = innerHeight;
    const ratio = Math.min(devicePixelRatio || 1, 2, Math.sqrt(MAX_PIXELS / (width * height)));
    renderer?.resize(width, height, ratio);
  };

  const frame = (now: number) => {
    request = 0;
    flow.advance(Math.min((now - last) / 1000, 0.05));
    last = now;
    renderer?.draw(flow);
    wake();
  };
  const wake = () => {
    if (!running || still || document.hidden || request || !renderer) return;
    last ||= performance.now();
    request = requestAnimationFrame(frame);
  };
  const sleep = () => {
    cancelAnimationFrame(request);
    request = 0;
    last = 0;
  };

  const start = (fresh: boolean) => {
    clearTimeout(stopTimer);
    running = true;
    if (renderer === undefined) {
      renderer = createBloodRenderer(canvas);
      measure();
    }
    flow.reset(innerWidth, innerHeight);
    if (!fresh || still) flow.settle(ALREADY_RUN);
    renderer?.draw(flow);
    wake();
  };

  if (running) start(false);

  window.addEventListener("monodrive:arch", (e) => {
    const { arch, prev, animate } = (e as CustomEvent<{ arch: Arch; prev: Arch; animate: boolean }>).detail;
    if (arch === prev) return;
    if (arch === "blood") {
      start(animate);
    } else {
      stopTimer = window.setTimeout(() => {
        running = false;
        sleep();
      }, FADE_OUT);
    }
  });

  let resizeTimer = 0;
  window.addEventListener(
    "resize",
    () => {
      clearTimeout(resizeTimer);
      resizeTimer = window.setTimeout(() => {
        if (!running) return;
        measure();
        flow.reset(innerWidth, innerHeight);
        flow.settle(ALREADY_RUN);
        renderer?.draw(flow);
      }, 120);
    },
    { passive: true },
  );
  document.addEventListener("visibilitychange", () => (document.hidden ? sleep() : wake()));
}

import { useEffect, useRef, useState, type MutableRefObject } from "react";
import type { AssistantState, AudioLevel } from "../lib/ipc";

interface OrbProps {
  state: AssistantState;
  levelRef: MutableRefObject<AudioLevel>;
  suspended?: boolean;
  className?: string;
}

function stateColor(state: AssistantState): [number, number, number] {
  switch (state) {
    case "listening":
      return [105, 244, 231];
    case "thinking":
      return [125, 226, 255];
    case "speaking":
      return [139, 190, 255];
    case "muted":
      return [113, 128, 156];
    default:
      return [86, 190, 211];
  }
}

function drawOrb(
  canvas: HTMLCanvasElement,
  state: AssistantState,
  energy: number,
  time: number,
): void {
  const rect = canvas.getBoundingClientRect();
  if (rect.width < 2 || rect.height < 2) return;
  const dpr = Math.min(2, window.devicePixelRatio || 1);
  const width = Math.round(rect.width * dpr);
  const height = Math.round(rect.height * dpr);
  if (canvas.width !== width || canvas.height !== height) {
    canvas.width = width;
    canvas.height = height;
  }
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, rect.width, rect.height);

  const w = rect.width;
  const h = rect.height;
  const cx = w / 2;
  const cy = h / 2;
  const unit = Math.min(w, h);
  const [red, green, blue] = stateColor(state);
  const active = state === "listening" || state === "thinking" || state === "speaking";
  const breathe = active ? Math.sin(time / 760) * 0.5 + 0.5 : 0;
  const radius = unit * (0.185 + energy * 0.035 + breathe * 0.006);

  const aura = ctx.createRadialGradient(cx, cy, radius * 0.2, cx, cy, unit * 0.49);
  aura.addColorStop(0, `rgba(${red}, ${green}, ${blue}, ${0.11 + energy * 0.16})`);
  aura.addColorStop(0.42, `rgba(${red}, ${green}, ${blue}, ${0.06 + energy * 0.1})`);
  aura.addColorStop(1, `rgba(${red}, ${green}, ${blue}, 0)`);
  ctx.fillStyle = aura;
  ctx.beginPath();
  ctx.arc(cx, cy, unit * 0.49, 0, Math.PI * 2);
  ctx.fill();

  ctx.save();
  ctx.translate(cx, cy);
  ctx.rotate(time / 3800);
  ctx.lineWidth = 1.2;
  ctx.strokeStyle = `rgba(${red}, ${green}, ${blue}, ${0.18 + energy * 0.32})`;
  ctx.beginPath();
  ctx.arc(0, 0, unit * (0.31 + energy * 0.018), -0.7, 1.5);
  ctx.stroke();
  ctx.restore();

  ctx.save();
  ctx.translate(cx, cy);
  ctx.rotate(-time / 5400);
  ctx.lineWidth = 0.9;
  ctx.strokeStyle = `rgba(190, 240, 255, ${0.1 + energy * 0.18})`;
  ctx.beginPath();
  ctx.arc(0, 0, unit * (0.365 + energy * 0.012), 1.9, 3.8);
  ctx.stroke();
  ctx.restore();

  const sphere = ctx.createRadialGradient(
    cx - radius * 0.34,
    cy - radius * 0.38,
    radius * 0.08,
    cx,
    cy,
    radius,
  );
  sphere.addColorStop(0, "rgba(246, 255, 255, 0.98)");
  sphere.addColorStop(0.16, `rgba(${red}, ${green}, ${blue}, 0.96)`);
  sphere.addColorStop(0.5, `rgba(${Math.round(red * 0.42)}, ${Math.round(green * 0.58)}, 196, 0.78)`);
  sphere.addColorStop(0.82, "rgba(22, 47, 92, 0.9)");
  sphere.addColorStop(1, "rgba(4, 10, 24, 0.94)");
  ctx.fillStyle = sphere;
  ctx.beginPath();
  ctx.arc(cx, cy, radius, 0, Math.PI * 2);
  ctx.fill();

  ctx.strokeStyle = `rgba(220, 250, 255, ${0.2 + energy * 0.28})`;
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.arc(cx, cy, radius - 0.5, 0, Math.PI * 2);
  ctx.stroke();

  ctx.fillStyle = `rgba(235, 255, 255, ${0.2 + energy * 0.3})`;
  ctx.beginPath();
  ctx.ellipse(cx - radius * 0.28, cy - radius * 0.36, radius * 0.18, radius * 0.09, -0.5, 0, Math.PI * 2);
  ctx.fill();
}

export default function Orb({
  state,
  levelRef,
  suspended = false,
  className = "",
}: OrbProps) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [hidden, setHidden] = useState(() => document.visibilityState === "hidden");
  const [resizeTick, setResizeTick] = useState(0);
  const active = state === "listening" || state === "thinking" || state === "speaking";

  useEffect(() => {
    const onVisibility = () => setHidden(document.visibilityState === "hidden");
    document.addEventListener("visibilitychange", onVisibility);
    return () => document.removeEventListener("visibilitychange", onVisibility);
  }, []);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const observer = new ResizeObserver(() => setResizeTick((value) => value + 1));
    observer.observe(canvas);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || hidden || suspended) return;
    let frame = 0;
    let stopped = false;
    let last = performance.now();
    let energy = 0;

    const tick = (now: number) => {
      if (stopped) return;
      const dt = Math.min(0.05, Math.max(0, (now - last) / 1000));
      last = now;
      const level = levelRef.current;
      let target = 0;
      if (active) {
        if (state === "listening") {
          target = 0.24 + Math.min(1, Math.max(0, level.input)) * 0.76;
        } else if (state === "speaking") {
          target = 0.2 + Math.min(1, Math.max(0, level.output)) * 0.8;
        } else {
          target = 0.4 + (Math.sin(now / 620) * 0.5 + 0.5) * 0.22;
        }
      }
      energy += (target - energy) * Math.min(1, dt * 8);
      drawOrb(canvas, state, energy, now);
      if (active || energy > 0.008) {
        frame = requestAnimationFrame(tick);
      } else {
        drawOrb(canvas, state, 0, now);
      }
    };

    frame = requestAnimationFrame(tick);
    return () => {
      stopped = true;
      cancelAnimationFrame(frame);
    };
  }, [active, hidden, levelRef, resizeTick, state, suspended]);

  return (
    <div className={`orb-stage ${className}`} aria-hidden="true">
      <div className="orb-aura" />
      <canvas ref={canvasRef} className="orb-canvas" />
    </div>
  );
}

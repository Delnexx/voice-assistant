import { useEffect, useRef, useState, type MutableRefObject } from "react";
import type { AssistantState, AudioLevel } from "../lib/ipc";

interface OrbProps {
  state: AssistantState;
  levelRef: MutableRefObject<AudioLevel>;
  suspended?: boolean;
  className?: string;
}

const VERTEX_SHADER = `
attribute vec2 a_pos;
void main() {
  gl_Position = vec4(a_pos, 0.0, 1.0);
}
`;

const FRAGMENT_SHADER = `
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif

uniform vec2 u_res;
uniform float u_time;
uniform float u_energy;
uniform float u_pulse;
uniform vec4 u_mode; // x listening, y thinking, z speaking, w muted

float hash31(vec3 p) {
  p = fract(p * 0.1031);
  p += dot(p, p.yzx + 33.33);
  return fract((p.x + p.y) * p.z);
}

float noise3(vec3 p) {
  vec3 i = floor(p);
  vec3 f = fract(p);
  vec3 u = f * f * (3.0 - 2.0 * f);
  float n000 = hash31(i);
  float n100 = hash31(i + vec3(1.0, 0.0, 0.0));
  float n010 = hash31(i + vec3(0.0, 1.0, 0.0));
  float n110 = hash31(i + vec3(1.0, 1.0, 0.0));
  float n001 = hash31(i + vec3(0.0, 0.0, 1.0));
  float n101 = hash31(i + vec3(1.0, 0.0, 1.0));
  float n011 = hash31(i + vec3(0.0, 1.0, 1.0));
  float n111 = hash31(i + vec3(1.0, 1.0, 1.0));
  return mix(
    mix(mix(n000, n100, u.x), mix(n010, n110, u.x), u.y),
    mix(mix(n001, n101, u.x), mix(n011, n111, u.x), u.y),
    u.z
  );
}

float fbm(vec3 p) {
  float sum = 0.0;
  float amp = 0.55;
  for (int i = 0; i < 4; i++) {
    sum += amp * noise3(p);
    p = p * 2.03 + vec3(13.1, 7.7, 5.3);
    amp *= 0.5;
  }
  return sum;
}

vec3 rotateY(vec3 p, float a) {
  float c = cos(a);
  float s = sin(a);
  return vec3(c * p.x + s * p.z, p.y, -s * p.x + c * p.z);
}

void main() {
  vec2 uv = (gl_FragCoord.xy - 0.5 * u_res) / min(u_res.x, u_res.y);
  float t = u_time;
  float listen = u_mode.x;
  float think = u_mode.y;
  float speak = u_mode.z;
  float mute = u_mode.w;
  float energy = clamp(u_energy, 0.0, 1.0);

  float breathe = 0.5 + 0.5 * sin(t * 0.85);
  float scale = 0.244
    + 0.007 * breathe
    + listen * (0.018 + energy * 0.04)
    + speak * (0.012 + energy * 0.028);

  float r = length(uv);
  float angle = atan(uv.y, uv.x);

  // Organic silhouette deformation: calm idle, attentive listening, voice waves.
  // All angular terms are periodic so the silhouette stays seamless at atan's ±PI cut.
  float idleRipple = 0.005 * sin(angle * 3.0 + t * 0.55) + 0.0035 * sin(angle * 5.0 - t * 0.4);
  float listenNoise = noise3(vec3(cos(angle) * 1.6, sin(angle) * 1.6, t * 0.55));
  float listenRipple = (0.008 + energy * 0.040) * sin(
    angle * 6.0 - t * 2.8 + listenNoise * 3.0
  );
  float speakA = sin(angle * 5.0 + t * 4.2 + sin(angle * 2.0 - t * 1.3) * 1.2);
  float speakB = sin(angle * 8.0 - t * 3.1 + 1.7);
  float speakRipple = (0.008 + energy * 0.055) * (0.65 * speakA + 0.35 * speakB);
  float thinkRipple = (0.008 + energy * 0.02) * sin(angle * 4.0 + t * 1.6);
  float shape = idleRipple + listen * listenRipple + speak * speakRipple + think * thinkRipple;
  shape *= 1.0 - mute * 0.85;

  float R = scale * (1.0 + shape);

  // Restrained state palette: deep azure idle, pure cyan listening, soft periwinkle speaking.
  vec3 accent = vec3(0.40, 0.84, 0.97);
  accent = mix(accent, vec3(0.40, 0.52, 0.90), think * 0.45);
  accent = mix(accent, vec3(0.48, 0.94, 1.0), listen * 0.80);
  accent = mix(accent, vec3(0.48, 0.68, 1.0), speak * 0.55);
  accent = mix(accent, vec3(0.58, 0.63, 0.71), mute * 0.85);

  float haloFalloff = exp(-max(r - R, 0.0) * 7.6);
  // Fade the halo to exact zero before the quad boundary so the canvas square never shows.
  float edgeFade = 1.0 - smoothstep(0.325, 0.47, r);
  float haloBase = 0.10 + 0.035 * breathe + listen * (0.08 + energy * 0.12)
    + speak * (0.08 + 0.14 * u_pulse + energy * 0.10) + think * 0.08;
  haloBase *= 1.0 - mute * 0.55;
  float haloAlpha = clamp(haloBase * haloFalloff * edgeFade, 0.0, 0.6);

  float aa = 1.6 / min(u_res.x, u_res.y);
  float edge = smoothstep(R + aa, R - aa * 1.5, r);
  vec3 surface = accent * 0.2;

  if (edge > 0.001) {
    vec2 q = uv / R;
    float inside = clamp(dot(q, q), 0.0, 1.0);
    float z = sqrt(max(0.0, 1.0 - inside));
    vec3 n = normalize(vec3(q, z + 0.0001));
    vec3 sp = rotateY(n, t * 0.16 + think * t * 0.24);

    float pattern = fbm(sp * 2.1 + vec3(0.0, t * 0.16, t * 0.05));
    float veinField = fbm(sp * 3.2 + vec3(t * 0.08, 0.0, t * 0.11));
    float veins = pow(1.0 - abs(2.0 * veinField - 1.0), 3.0);
    float swirl = fbm(sp * 1.4 + vec3(t * 0.1, -t * 0.12, 0.0));

    vec3 lightDir = normalize(vec3(-0.42, 0.62, 0.66));
    float diff = clamp(dot(n, lightDir), 0.0, 1.0);
    float spec = pow(
      clamp(dot(reflect(-lightDir, n), vec3(0.0, 0.0, 1.0)), 0.0, 1.0),
      26.0
    );
    float fresnel = pow(1.0 - z, 2.4);
    float core = exp(-inside * 2.4);

    vec3 deep = accent * 0.10;
    vec3 mid = accent * 0.55;
    vec3 light = mix(accent, vec3(0.84, 0.96, 1.0), 0.55);

    surface = mix(deep, mid, 0.30 + 0.45 * diff + 0.25 * swirl);
    surface += light * (0.20 * pattern + 0.34 * veins * (0.55 + 0.45 * breathe));

    float listenBand = sin(q.y * 9.0 + t * 3.0 + pattern * 5.0) * 0.5 + 0.5;
    surface += mix(accent, vec3(0.78, 0.99, 1.0), 0.6) * listen * energy * 0.28 * listenBand;

    float speakBand = sin(
      q.x * 6.5 - t * 4.0 + swirl * 4.0 + sin(q.y * 5.0 + t * 1.3)
    ) * 0.5 + 0.5;
    surface += mix(accent, vec3(0.86, 0.93, 1.0), 0.5) * speak * (0.08 + energy * 0.34) * speakBand;

    surface += mix(accent, vec3(0.9, 0.98, 1.0), 0.45) * core
      * (0.26 + 0.16 * breathe + listen * 0.15 + speak * energy * 0.15 + think * 0.10);
    surface += light * fresnel * (0.32 + 0.18 * breathe + listen * 0.24 + speak * 0.2);
    surface += vec3(0.92, 0.98, 1.0) * spec * (0.36 + listen * 0.2 + speak * 0.14);
    surface *= mix(1.0, 0.74, pow(1.0 - z, 0.55) * 0.55);
  }

  vec3 finalColor = mix(accent, surface, edge);
  float finalAlpha = max(haloAlpha * (1.0 - edge), edge);
  gl_FragColor = vec4(finalColor, finalAlpha);
}
`;

interface ModeWeights {
  listen: number;
  think: number;
  speak: number;
  mute: number;
}

function targetWeights(state: AssistantState): ModeWeights {
  return {
    listen: state === "listening" ? 1 : 0,
    think: state === "thinking" ? 1 : 0,
    speak: state === "speaking" ? 1 : 0,
    mute: state === "muted" ? 1 : 0,
  };
}

function compileShader(
  gl: WebGLRenderingContext,
  type: number,
  source: string,
): WebGLShader | null {
  const shader = gl.createShader(type);
  if (!shader) return null;
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
    gl.deleteShader(shader);
    return null;
  }
  return shader;
}

export default function Orb({
  state,
  levelRef,
  suspended = false,
  className = "",
}: OrbProps) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const stateRef = useRef(state);
  stateRef.current = state;
  const [hidden, setHidden] = useState(() => document.visibilityState === "hidden");
  const [fallback, setFallback] = useState(false);

  useEffect(() => {
    const onVisibility = () => setHidden(document.visibilityState === "hidden");
    document.addEventListener("visibilitychange", onVisibility);
    return () => document.removeEventListener("visibilitychange", onVisibility);
  }, []);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || hidden || suspended) return;

    const gl = canvas.getContext("webgl", {
      alpha: true,
      antialias: true,
      premultipliedAlpha: true,
      powerPreference: "high-performance",
    });
    if (!gl || gl.isContextLost()) {
      setFallback(true);
      return;
    }

    const vertex = compileShader(gl, gl.VERTEX_SHADER, VERTEX_SHADER);
    const fragment = compileShader(gl, gl.FRAGMENT_SHADER, FRAGMENT_SHADER);
    if (!vertex || !fragment) {
      setFallback(true);
      return;
    }
    const program = gl.createProgram();
    if (!program) {
      setFallback(true);
      return;
    }
    gl.attachShader(program, vertex);
    gl.attachShader(program, fragment);
    gl.linkProgram(program);
    gl.deleteShader(vertex);
    gl.deleteShader(fragment);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
      gl.deleteProgram(program);
      setFallback(true);
      return;
    }

    const buffer = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.bufferData(
      gl.ARRAY_BUFFER,
      new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]),
      gl.STATIC_DRAW,
    );
    const position = gl.getAttribLocation(program, "a_pos");
    gl.useProgram(program);
    gl.enableVertexAttribArray(position);
    gl.vertexAttribPointer(position, 2, gl.FLOAT, false, 0, 0);

    const uniforms = {
      res: gl.getUniformLocation(program, "u_res"),
      time: gl.getUniformLocation(program, "u_time"),
      energy: gl.getUniformLocation(program, "u_energy"),
      pulse: gl.getUniformLocation(program, "u_pulse"),
      mode: gl.getUniformLocation(program, "u_mode"),
    };

    gl.enable(gl.BLEND);
    gl.blendFuncSeparate(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA, gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    gl.clearColor(0, 0, 0, 0);

    const weights: ModeWeights = { listen: 0, think: 0, speak: 0, mute: 0 };
    let energy = 0;
    let pulse = 0;
    let elapsed = 0;
    let last = performance.now();
    let frame = 0;
    let stopped = false;
    let needsResize = true;

    const observer = new ResizeObserver(() => {
      needsResize = true;
    });
    observer.observe(canvas);

    const resize = () => {
      const rect = canvas.getBoundingClientRect();
      if (rect.width < 2 || rect.height < 2) return false;
      const dpr = Math.min(2, window.devicePixelRatio || 1);
      const width = Math.round(rect.width * dpr);
      const height = Math.round(rect.height * dpr);
      if (canvas.width !== width || canvas.height !== height) {
        canvas.width = width;
        canvas.height = height;
      }
      gl.viewport(0, 0, width, height);
      return true;
    };

    const tick = (now: number) => {
      if (stopped) return;
      const dt = Math.min(0.05, Math.max(0, (now - last) / 1000));
      last = now;
      elapsed += dt;

      const current = stateRef.current;
      const target = targetWeights(current);
      const smooth = 1 - Math.exp(-dt * 6.5);
      weights.listen += (target.listen - weights.listen) * smooth;
      weights.think += (target.think - weights.think) * smooth;
      weights.speak += (target.speak - weights.speak) * smooth;
      weights.mute += (target.mute - weights.mute) * smooth;

      const level = levelRef.current;
      const input = Math.min(1, Math.max(0, level.input));
      const output = Math.min(1, Math.max(0, level.output));
      let targetEnergy = 0;
      if (current === "listening") targetEnergy = input;
      else if (current === "speaking") targetEnergy = output;
      else if (current === "thinking") targetEnergy = 0.28 + 0.12 * Math.sin(elapsed * 1.4);
      const energyEase = 1 - Math.exp(-dt * (targetEnergy > energy ? 10 : 3.6));
      energy += (targetEnergy - energy) * energyEase;
      pulse += ((current === "speaking" ? output : 0) - pulse) * (1 - Math.exp(-dt * 9));

      if (needsResize) {
        needsResize = false;
        if (!resize()) {
          frame = requestAnimationFrame(tick);
          return;
        }
      }

      gl.clear(gl.COLOR_BUFFER_BIT);
      gl.useProgram(program);
      gl.uniform2f(uniforms.res, canvas.width, canvas.height);
      gl.uniform1f(uniforms.time, elapsed);
      gl.uniform1f(uniforms.energy, energy);
      gl.uniform1f(uniforms.pulse, pulse);
      gl.uniform4f(uniforms.mode, weights.listen, weights.think, weights.speak, weights.mute);
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);

      frame = requestAnimationFrame(tick);
    };

    frame = requestAnimationFrame(tick);
    return () => {
      stopped = true;
      observer.disconnect();
      cancelAnimationFrame(frame);
      gl.deleteBuffer(buffer);
      gl.deleteProgram(program);
    };
  }, [hidden, levelRef, suspended]);

  return (
    <div className={`orb-stage ${className}`} aria-hidden="true">
      <div className="orb-aura" />
      {fallback && <div className="orb-fallback" />}
      <canvas ref={canvasRef} className="orb-canvas" />
    </div>
  );
}

<script lang="ts" module>
  export type OrbState = "idle" | "thinking" | "writing" | "acting" | "approval" | "error" | "offline";

  type Look = {
    color: [number, number, number];
    energy: number;
    rings: number;
    pulse: number;
    breath: number;
    dim: number;
    /** How fast time runs for the shader. */
    speed: number;
    /** Frames per second worth drawing in this state. */
    fps: number;
  };

  const CYAN: [number, number, number] = [0.231, 0.91, 1.0];
  const LOOKS: Record<OrbState, Look> = {
    idle: { color: CYAN, energy: 0.12, rings: 0.18, pulse: 0, breath: 1, dim: 0, speed: 0.45, fps: 24 },
    thinking: { color: CYAN, energy: 0.75, rings: 1, pulse: 0, breath: 0.4, dim: 0, speed: 1.3, fps: 60 },
    writing: { color: CYAN, energy: 0.55, rings: 0.45, pulse: 0, breath: 0.6, dim: 0, speed: 1, fps: 60 },
    acting: { color: [0.45, 0.95, 1.0], energy: 1, rings: 0.55, pulse: 1, breath: 0.3, dim: 0, speed: 1.4, fps: 60 },
    approval: { color: [1.0, 0.71, 0.28], energy: 0.45, rings: 0.2, pulse: 0.55, breath: 2.2, dim: 0, speed: 0.8, fps: 45 },
    error: { color: [1.0, 0.42, 0.47], energy: 0.35, rings: 0, pulse: 0, breath: 0.6, dim: 0, speed: 0.6, fps: 30 },
    offline: { color: [0.55, 0.64, 0.72], energy: 0.04, rings: 0, pulse: 0, breath: 0.3, dim: 1, speed: 0.2, fps: 10 },
  };
</script>

<script lang="ts">
  import { onMount } from "svelte";

  let { phase = "idle", size = 56 }: { phase?: OrbState; size?: number } = $props();

  let canvas: HTMLCanvasElement;
  let fallback = $state(false);

  const VERTEX = `#version 300 es
in vec2 p;
void main() { gl_Position = vec4(p, 0.0, 1.0); }`;

  // A lit sphere of slowly churning light, with orbit rings (thinking), outgoing ripples (acting)
  // and breathing (idle, approval). Output is premultiplied by alpha for the transparent window.
  const FRAGMENT = `#version 300 es
precision highp float;
uniform vec2 uRes;
uniform float uTime, uEnergy, uRings, uPulse, uBreath, uDim;
uniform vec3 uColor;
out vec4 outColor;

float hash(vec2 p) { p = fract(p * vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x * p.y); }
float noise(vec2 p) {
  vec2 i = floor(p), f = fract(p), u = f * f * (3.0 - 2.0 * f);
  return mix(mix(hash(i), hash(i + vec2(1, 0)), u.x), mix(hash(i + vec2(0, 1)), hash(i + vec2(1, 1)), u.x), u.y);
}
float fbm(vec2 p) {
  float v = 0.0, a = 0.5;
  for (int i = 0; i < 4; i++) { v += a * noise(p); p = p * 2.03 + vec2(1.7, 9.2); a *= 0.5; }
  return v;
}
float ring(vec2 p, float r, float tilt, float turn, float width) {
  float c = cos(turn), s = sin(turn);
  vec2 q = vec2(c * p.x - s * p.y, s * p.x + c * p.y);
  q.y /= tilt;
  return smoothstep(width, 0.0, abs(length(q) - r));
}

void main() {
  vec2 uv = (gl_FragCoord.xy - 0.5 * uRes) / (0.5 * min(uRes.x, uRes.y));
  float t = uTime;
  float R = 0.5 * (1.0 + uBreath * 0.035 * sin(t * 1.7));
  float d = length(uv);
  float inside = smoothstep(R, R - 0.02, d);

  vec2 sp = uv / R;
  float z = sqrt(max(0.0, 1.0 - dot(sp, sp)));
  float drift = 0.35 + uEnergy;
  vec2 flow = sp * 1.5 + vec2(t * 0.09, -t * 0.06) * drift;
  float n = fbm(flow + 1.6 * fbm(flow * 1.4 + t * 0.12 * drift));
  float rim = pow(1.0 - z, 2.4);

  vec3 col = mix(uColor * 0.08, uColor, clamp(n * 0.6 + rim * 0.95, 0.0, 1.0));
  col += vec3(1.0) * pow(n, 4.0) * (0.25 + 0.45 * uEnergy);
  col *= inside;
  col += uColor * exp(-d * d * 20.0) * (0.35 + 0.45 * uEnergy);
  col += uColor * exp(-max(d - R, 0.0) * 8.0) * (1.0 - inside) * (0.28 + 0.3 * uEnergy);

  float rings = ring(uv, R * 1.34, 0.3, t * 0.55, 0.016) + 0.7 * ring(uv, R * 1.52, 0.2, 1.3 - t * 0.4, 0.013);
  col += uColor * rings * uRings * (1.0 - 0.55 * inside);

  float phase = fract(t * 0.6);
  col += uColor * smoothstep(0.025, 0.0, abs(d - (R + phase * 0.5))) * (1.0 - phase) * uPulse;

  float grey = dot(col, vec3(0.3, 0.45, 0.25));
  col = mix(col, vec3(grey), uDim * 0.8) * (1.0 - uDim * 0.45);
  float alpha = clamp(max(max(col.r, col.g), col.b) * 1.15 + inside * 0.92, 0.0, 1.0);
  outColor = vec4(min(col, vec3(alpha)), alpha);
}`;

  onMount(() => {
    const gl = canvas.getContext("webgl2", { premultipliedAlpha: true, alpha: true, antialias: false });
    if (!gl) {
      fallback = true;
      return;
    }
    const program = link(gl);
    if (!program) {
      fallback = true;
      return;
    }
    const buffer = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
    const position = gl.getAttribLocation(program, "p");
    gl.enableVertexAttribArray(position);
    gl.vertexAttribPointer(position, 2, gl.FLOAT, false, 0, 0);
    gl.useProgram(program);
    const u = (name: string) => gl.getUniformLocation(program, name);
    const uniforms = {
      res: u("uRes"),
      time: u("uTime"),
      energy: u("uEnergy"),
      rings: u("uRings"),
      pulse: u("uPulse"),
      breath: u("uBreath"),
      dim: u("uDim"),
      color: u("uColor"),
    };

    const reduced = matchMedia("(prefers-reduced-motion: reduce)");
    const now = { ...LOOKS[phase], color: [...LOOKS[phase].color] as [number, number, number] };
    let time = Math.random() * 100;
    let last = performance.now();
    let lastDraw = 0;
    let frame = 0;

    const draw = (stamp: number) => {
      frame = requestAnimationFrame(draw);
      const target = LOOKS[phase];
      if (stamp - lastDraw < 1000 / target.fps - 2) return;
      lastDraw = stamp;
      const dt = Math.min((stamp - last) / 1000, 0.1);
      last = stamp;

      // Ease every parameter toward the state's look (about 0.4 s).
      const k = 1 - Math.exp(-dt * 6);
      for (const key of ["energy", "rings", "pulse", "breath", "dim", "speed"] as const) {
        now[key] += (target[key] - now[key]) * k;
      }
      for (let i = 0; i < 3; i++) now.color[i] += (target.color[i] - now.color[i]) * k;
      time += dt * now.speed * (reduced.matches ? 0.25 : 1);

      const dpr = Math.min(devicePixelRatio || 1, 2);
      const px = Math.round(size * dpr);
      if (canvas.width !== px || canvas.height !== px) {
        canvas.width = px;
        canvas.height = px;
      }
      gl.viewport(0, 0, px, px);
      gl.uniform2f(uniforms.res, px, px);
      gl.uniform1f(uniforms.time, time);
      gl.uniform1f(uniforms.energy, now.energy);
      gl.uniform1f(uniforms.rings, reduced.matches ? now.rings * 0.5 : now.rings);
      gl.uniform1f(uniforms.pulse, reduced.matches ? 0 : now.pulse);
      gl.uniform1f(uniforms.breath, now.breath);
      gl.uniform1f(uniforms.dim, now.dim);
      gl.uniform3f(uniforms.color, now.color[0], now.color[1], now.color[2]);
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    };

    // Hidden window: no frames at all.
    const visibility = () => {
      cancelAnimationFrame(frame);
      if (document.visibilityState === "visible") {
        last = performance.now();
        frame = requestAnimationFrame(draw);
      }
    };
    document.addEventListener("visibilitychange", visibility);
    frame = requestAnimationFrame(draw);

    return () => {
      cancelAnimationFrame(frame);
      document.removeEventListener("visibilitychange", visibility);
      gl.getExtension("WEBGL_lose_context")?.loseContext();
    };
  });

  function link(gl: WebGL2RenderingContext): WebGLProgram | null {
    const compile = (type: number, source: string) => {
      const shader = gl.createShader(type);
      if (!shader) return null;
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
        console.error(gl.getShaderInfoLog(shader));
        return null;
      }
      return shader;
    };
    const vs = compile(gl.VERTEX_SHADER, VERTEX);
    const fs = compile(gl.FRAGMENT_SHADER, FRAGMENT);
    const program = gl.createProgram();
    if (!vs || !fs || !program) return null;
    gl.attachShader(program, vs);
    gl.attachShader(program, fs);
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
      console.error(gl.getProgramInfoLog(program));
      return null;
    }
    return program;
  }
</script>

<div class="orb" class:fallback data-state={phase} style:width="{size}px" style:height="{size}px">
  <canvas bind:this={canvas} style:width="{size}px" style:height="{size}px" aria-hidden="true"></canvas>
</div>

<style>
  .orb {
    position: relative;
    flex: none;
  }
  canvas {
    display: block;
  }
  /* Without WebGL2: a static glow in the state's color. */
  .fallback canvas {
    display: none;
  }
  .fallback {
    border-radius: 50%;
    background: radial-gradient(circle, #e6fbff 0 8%, var(--orb, #3be8ff) 22%, transparent 62%);
  }
  .fallback[data-state="approval"] {
    --orb: #ffb547;
  }
  .fallback[data-state="error"] {
    --orb: #ff6b78;
  }
  .fallback[data-state="offline"] {
    --orb: #5d6b78;
  }
</style>

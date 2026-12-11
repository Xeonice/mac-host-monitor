'use client';

import React, { useEffect, useRef } from 'react';

interface ElasticChromeCanvasProps {
  dark: boolean;
  containerRef: React.RefObject<HTMLElement | null>;
  onPointerMoveFrame?: (clientX: number, clientY: number) => void;
}

const VS = `
  attribute vec2 a_pos;
  varying vec2 v_uv;
  void main() {
    v_uv = a_pos * 0.5 + 0.5;
    gl_Position = vec4(a_pos, 0.0, 1.0);
  }
`;

const FS_CHROME = `
  precision highp float;
  varying vec2 v_uv;
  uniform sampler2D u_tex;
  uniform vec2 u_texSize;
  uniform vec2 u_res;
  uniform vec2 u_mouse;
  uniform float u_time;
  uniform float u_dark;

  float hash(vec2 p) { return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453123); }

  float decode16(vec2 uv) {
    vec4 t = texture2D(u_tex, clamp(uv, 0.002, 0.998));
    return (t.r * 255.0 + t.g * (255.0 / 256.0)) / 255.0;
  }

  float sample16(vec2 uv) {
    vec2 p = uv * u_texSize - 0.5;
    vec2 f = fract(p);
    vec2 base = (floor(p) + 0.5) / u_texSize;
    vec2 px = 1.0 / u_texSize;
    float a = decode16(base);
    float b = decode16(base + vec2(px.x, 0.0));
    float c = decode16(base + vec2(0.0, px.y));
    float d = decode16(base + px);
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
  }

  float clothHeight(vec2 uv) {
    float mem = sample16(uv) * 2.0 - 1.0;
    float t = u_time * 0.32;
    float fold = sin(uv.x * 4.5 + uv.y * 2.1 + t + sin(uv.y * 2.9 - t * 0.6) * 0.72) * 0.14
               + sin(uv.x * 2.3 - uv.y * 3.4 - t * 0.5) * 0.085;
    return fold + mem * 1.4;
  }

  void main() {
    vec2 uv = v_uv;
    vec2 eps = 1.25 / u_texSize;
    float hL = clothHeight(uv - vec2(eps.x, 0.0));
    float hR = clothHeight(uv + vec2(eps.x, 0.0));
    float hD = clothHeight(uv - vec2(0.0, eps.y));
    float hU = clothHeight(uv + vec2(0.0, eps.y));

    vec3 N = normalize(vec3((hL - hR) * 5.4, (hD - hU) * 5.4, 1.0));
    vec3 R = reflect(vec3(0.0, 0.0, -1.0), N);

    float angle = (u_mouse.x - 0.5) * 0.85;
    float proj = R.x * cos(angle) + R.y * sin(angle) + (u_mouse.y - 0.5) * 0.4;
    float band1 = exp(-pow((proj - 0.18) * 4.8, 2.0));
    float band2 = exp(-pow((proj + 0.42) * 3.4, 2.0)) * 0.52;
    float razorSpec = exp(-pow((proj - 0.18) * 18.0, 2.0));
    float fresnel = pow(1.0 - max(N.z, 0.0), 2.4);

    vec3 colDark = vec3(0.012, 0.012, 0.016)
                 + vec3(0.17, 0.175, 0.19) * band1
                 + vec3(0.095, 0.10, 0.11) * band2
                 + vec3(0.52) * razorSpec * (0.65 + 0.35 * fresnel)
                 + vec3(0.22) * fresnel;

    vec3 colLight = vec3(0.958, 0.960, 0.968)
                  - vec3(0.095, 0.10, 0.11) * (1.0 - band1) * 0.7
                  - vec3(0.05) * band2
                  + vec3(0.13) * razorSpec
                  - vec3(0.13) * fresnel;

    float textQuiet = exp(-pow((uv.x - 0.5) * 2.1, 2.0) - pow((uv.y - 0.8) * 4.0, 2.0));
    vec3 col = mix(colLight, colDark, u_dark);
    vec3 quietBase = mix(vec3(0.965, 0.967, 0.973), vec3(0.012, 0.012, 0.016), u_dark);
    col = mix(col, mix(quietBase, col, 0.5), textQuiet * 0.52);

    float bottomFade = smoothstep(0.0, 0.14, uv.y);
    col = mix(mix(vec3(0.96), vec3(0.0), u_dark), col, 0.25 + 0.75 * bottomFade);

    float grain = (hash(uv * u_res + fract(u_time)) - 0.5) * 0.01;
    gl_FragColor = vec4(col + grain, 1.0);
  }
`;

export const ElasticChromeCanvas: React.FC<ElasticChromeCanvasProps> = ({
  dark,
  containerRef,
  onPointerMoveFrame,
}) => {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const darkTargetRef = useRef<number>(dark ? 1 : 0);
  const darkValRef = useRef<number>(dark ? 1 : 0);
  const onPointerMoveRef = useRef(onPointerMoveFrame);

  useEffect(() => {
    onPointerMoveRef.current = onPointerMoveFrame;
  }, [onPointerMoveFrame]);

  useEffect(() => {
    darkTargetRef.current = dark ? 1 : 0;
    darkValRef.current = dark ? 1 : 0;
  }, [dark]);

  useEffect(() => {
    const canvas = canvasRef.current;
    const host = containerRef.current;
    if (!canvas || !host) return;

    const gl = canvas.getContext('webgl', {
      antialias: true,
      alpha: false,
      premultipliedAlpha: false,
    });
    if (!gl) return;

    const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;

    const compile = (type: number, src: string) => {
      const sh = gl.createShader(type);
      if (!sh) throw new Error('Shader creation failed');
      gl.shaderSource(sh, src);
      gl.compileShader(sh);
      if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
        const log = gl.getShaderInfoLog(sh) || 'Shader compile error';
        gl.deleteShader(sh);
        throw new Error(log);
      }
      return sh;
    };

    let prog: WebGLProgram;
    let vs: WebGLShader;
    let fs: WebGLShader;
    try {
      vs = compile(gl.VERTEX_SHADER, VS);
      fs = compile(gl.FRAGMENT_SHADER, FS_CHROME);
      const p = gl.createProgram();
      if (!p) return;
      gl.attachShader(p, vs);
      gl.attachShader(p, fs);
      gl.linkProgram(p);
      if (!gl.getProgramParameter(p, gl.LINK_STATUS)) return;
      prog = p;
    } catch {
      return;
    }

    const quad = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, quad);
    gl.bufferData(
      gl.ARRAY_BUFFER,
      new Float32Array([-1, -1, 1, -1, -1, 1, -1, 1, 1, -1, 1, 1]),
      gl.STATIC_DRAW,
    );

    const CW = 128;
    const CH = 84;
    const cH = new Float32Array(CW * CH);
    const cV = new Float32Array(CW * CH);
    const cNext = new Float32Array(CW * CH);
    const cPix = new Uint8Array(CW * CH * 4);
    const clothTex = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, clothTex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);

    const pressCloth = (ux: number, uy: number, force: number, radius = 9) => {
      const cx = Math.floor(ux * CW);
      const cy = Math.floor(uy * CH);
      for (let dy = -radius; dy <= radius; dy++) {
        for (let dx = -radius; dx <= radius; dx++) {
          const x = cx + dx;
          const y = cy + dy;
          if (x > 2 && x < CW - 3 && y > 2 && y < CH - 3) {
            const d = Math.hypot(dx, dy);
            if (d <= radius) {
              const k = Math.cos((d / radius) * Math.PI * 0.5);
              cV[y * CW + x] += force * k * k;
            }
          }
        }
      }
    };

    pressCloth(0.22, 0.66, 0.22, 11);
    pressCloth(0.78, 0.62, -0.18, 11);

    const stepCloth = () => {
      for (let y = 1; y < CH - 1; y++) {
        const row = y * CW;
        for (let x = 1; x < CW - 1; x++) {
          const i = row + x;
          const lap = (cH[i - 1] + cH[i + 1] + cH[i - CW] + cH[i + CW]) * 0.25 - cH[i];
          cV[i] = (cV[i] + lap * 0.34 - cH[i] * 0.017) * 0.946;
          cNext[i] = Math.tanh(cH[i] + cV[i]);
        }
      }
      for (let i = 0; i < CW * CH; i++) {
        cH[i] = cNext[i];
        const u = Math.max(0, Math.min(1, Math.tanh(cH[i]) * 0.5 + 0.5));
        const v16 = Math.round(u * 65535);
        const o = i * 4;
        cPix[o] = (v16 >> 8) & 255;
        cPix[o + 1] = v16 & 255;
        cPix[o + 2] = 0;
        cPix[o + 3] = 255;
      }
      gl.bindTexture(gl.TEXTURE_2D, clothTex);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, CW, CH, 0, gl.RGBA, gl.UNSIGNED_BYTE, cPix);
    };

    const resize = () => {
      const r = host.getBoundingClientRect();
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      const w = Math.max(1, Math.round(r.width * dpr));
      const h = Math.max(1, Math.round(r.height * dpr));
      if (canvas.width !== w || canvas.height !== h) {
        canvas.width = w;
        canvas.height = h;
      }
      gl.viewport(0, 0, w, h);
    };
    resize();

    const ro = new ResizeObserver(resize);
    ro.observe(host);

    const mouse = { x: 0.56, y: 0.54, tx: 0.56, ty: 0.54, lastUx: 0.56, lastUy: 0.54, hasLast: false };

    const onMove = (e: PointerEvent) => {
      const r = host.getBoundingClientRect();
      const ux = (e.clientX - r.left) / r.width;
      const uy = 1.0 - (e.clientY - r.top) / r.height;
      const px = mouse.hasLast ? mouse.lastUx : ux;
      const py = mouse.hasLast ? mouse.lastUy : uy;
      const dx = ux - px;
      const dy = uy - py;
      const dist = Math.hypot(dx, dy);
      mouse.lastUx = ux;
      mouse.lastUy = uy;
      mouse.hasLast = true;
      mouse.tx = ux;
      mouse.ty = uy;

      if (!reducedMotion) {
        const steps = Math.max(1, Math.min(7, Math.ceil(dist * 34)));
        for (let s = 1; s <= steps; s++) {
          pressCloth(px + dx * (s / steps), py + dy * (s / steps), Math.min(0.11, 0.032 + dist * 0.65), 9);
        }
      }
      onPointerMoveRef.current?.(e.clientX, e.clientY);
    };

    const onDown = (e: PointerEvent) => {
      if (reducedMotion) return;
      const target = e.target as HTMLElement | null;
      if (target?.closest('button, a, input, .app-frame, .cmd-strip')) return;
      const r = host.getBoundingClientRect();
      pressCloth((e.clientX - r.left) / r.width, 1.0 - (e.clientY - r.top) / r.height, 0.36, 12);
    };

    host.addEventListener('pointermove', onMove, { passive: true });
    host.addEventListener('pointerdown', onDown, { passive: true });

    let visible = true;
    const io = new IntersectionObserver(
      (entries) => {
        visible = entries[0]?.isIntersecting ?? true;
      },
      { threshold: 0.02 },
    );
    io.observe(host);

    const posLoc = gl.getAttribLocation(prog, 'a_pos');
    const uRes = gl.getUniformLocation(prog, 'u_res');
    const uMouse = gl.getUniformLocation(prog, 'u_mouse');
    const uTime = gl.getUniformLocation(prog, 'u_time');
    const uDark = gl.getUniformLocation(prog, 'u_dark');
    const uTex = gl.getUniformLocation(prog, 'u_tex');
    const uTexSize = gl.getUniformLocation(prog, 'u_texSize');

    let rafId = 0;
    let last = performance.now();
    let tSec = 0;

    const draw = (now: number) => {
      const dt = Math.min(0.05, (now - last) / 1000);
      last = now;
      if (visible) {
        if (!reducedMotion) {
          tSec += dt;
          stepCloth();
        } else if (tSec === 0) {
          tSec = 0.4;
          stepCloth();
        }
        darkValRef.current += (darkTargetRef.current - darkValRef.current) * 0.25;
        mouse.x += (mouse.tx - mouse.x) * 0.14;
        mouse.y += (mouse.ty - mouse.y) * 0.14;

        gl.useProgram(prog);
        gl.enableVertexAttribArray(posLoc);
        gl.bindBuffer(gl.ARRAY_BUFFER, quad);
        gl.vertexAttribPointer(posLoc, 2, gl.FLOAT, false, 0, 0);

        gl.uniform2f(uRes, canvas.width, canvas.height);
        gl.uniform2f(uMouse, mouse.x, mouse.y);
        gl.uniform1f(uTime, tSec);
        gl.uniform1f(uDark, darkValRef.current);
        gl.activeTexture(gl.TEXTURE0);
        gl.bindTexture(gl.TEXTURE_2D, clothTex);
        gl.uniform1i(uTex, 0);
        gl.uniform2f(uTexSize, CW, CH);
        gl.drawArrays(gl.TRIANGLES, 0, 6);
      }
      rafId = requestAnimationFrame(draw);
    };

    rafId = requestAnimationFrame(draw);

    return () => {
      cancelAnimationFrame(rafId);
      ro.disconnect();
      io.disconnect();
      host.removeEventListener('pointermove', onMove);
      host.removeEventListener('pointerdown', onDown);
      gl.deleteTexture(clothTex);
      gl.deleteBuffer(quad);
      gl.deleteProgram(prog);
      gl.deleteShader(vs);
      gl.deleteShader(fs);
    };
  }, [containerRef]);

  return <canvas ref={canvasRef} className="chrome-canvas" aria-hidden="true" />;
};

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

  // Aspect-isotropic draped silk folds so portrait mobile & wide desktop look equally natural
  float clothHeight(vec2 uv) {
    float mem = sample16(uv) * 2.0 - 1.0;
    float minDim = max(1.0, min(u_res.x, u_res.y));
    vec2 sp = (uv - 0.5) * (u_res / minDim);
    float t = u_time * 0.32;
    float fold = sin(sp.x * 3.2 + sp.y * 2.1 + t + sin(sp.y * 2.4 - t * 0.6) * 0.65) * 0.13
               + sin(sp.x * 1.9 - sp.y * 2.8 - t * 0.5) * 0.08;
    return fold + mem * 1.4;
  }

  void main() {
    vec2 uv = v_uv;
    // Exact equal screen-pixel finite-difference step so normals are 100% circular on any aspect ratio
    float cellPx = max(u_res.x / u_texSize.x, u_res.y / u_texSize.y);
    vec2 eps = vec2(cellPx * 1.2) / max(u_res, vec2(1.0));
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

    float textQuiet = exp(-pow((uv.x - 0.5) * 2.1, 2.0) - pow((uv.y - 0.82) * 4.0, 2.0));
    vec3 col = mix(colLight, colDark, u_dark);
    vec3 quietBase = mix(vec3(0.965, 0.967, 0.973), vec3(0.012, 0.012, 0.016), u_dark);
    col = mix(col, mix(quietBase, col, 0.5), textQuiet * 0.52);

    float bottomFade = smoothstep(0.0, 0.14, uv.y);
    col = mix(mix(vec3(0.96), vec3(0.0), u_dark), col, 0.25 + 0.75 * bottomFade);

    float grain = (hash(uv * u_res + fract(u_time)) - 0.5) * 0.01;
    gl_FragColor = vec4(col + grain, 1.0);
  }
`;

// Compute an isotropic simulation grid (~10,500 cells) whose CW/CH matches the canvas aspect ratio
// so ripples, drag wakes, and elastic wave propagation remain 100% circular on both iPhone portrait and wide desktop.
function computeGridDims(width: number, height: number): { w: number; h: number } {
  const aspect = Math.max(0.2, Math.min(3.2, width / Math.max(1, height)));
  const targetCells = 10500;
  let w = Math.round(Math.sqrt(targetCells * aspect));
  let h = Math.round(Math.sqrt(targetCells / aspect));
  w = Math.max(48, Math.min(180, w));
  h = Math.max(48, Math.min(260, h));
  return { w, h };
}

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

    const clothTex = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, clothTex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);

    let gridW = 128;
    let gridH = 84;
    let cH = new Float32Array(gridW * gridH);
    let cV = new Float32Array(gridW * gridH);
    let cNext = new Float32Array(gridW * gridH);
    let cPix = new Uint8Array(gridW * gridH * 4);

    // Exact screen-pixel circular impulse (compensating for any integer grid rounding)
    const pressCloth = (ux: number, uy: number, force: number, radiusFactor = 0.105) => {
      const r = host.getBoundingClientRect();
      const canvasW = Math.max(1, r.width);
      const canvasH = Math.max(1, r.height);
      const cellPxX = canvasW / gridW;
      const cellPxY = canvasH / gridH;
      const radPx = Math.max(36, Math.min(125, Math.min(canvasW, canvasH) * radiusFactor));
      const rx = Math.ceil(radPx / cellPxX);
      const ry = Math.ceil(radPx / cellPxY);
      const cx = ux * gridW;
      const cy = uy * gridH;
      const x0 = Math.max(2, Math.floor(cx - rx));
      const x1 = Math.min(gridW - 3, Math.ceil(cx + rx));
      const y0 = Math.max(2, Math.floor(cy - ry));
      const y1 = Math.min(gridH - 3, Math.ceil(cy + ry));

      for (let y = y0; y <= y1; y++) {
        const dyPx = (y - cy) * cellPxY;
        const row = y * gridW;
        for (let x = x0; x <= x1; x++) {
          const dxPx = (x - cx) * cellPxX;
          const dPx = Math.hypot(dxPx, dyPx);
          if (dPx <= radPx) {
            const k = Math.cos((dPx / radPx) * Math.PI * 0.5);
            cV[row + x] += force * k * k;
          }
        }
      }
    };

    const allocGrid = (w: number, h: number) => {
      gridW = w;
      gridH = h;
      cH = new Float32Array(gridW * gridH);
      cV = new Float32Array(gridW * gridH);
      cNext = new Float32Array(gridW * gridH);
      cPix = new Uint8Array(gridW * gridH * 4);
      pressCloth(0.24, 0.72, 0.22, 0.14);
      pressCloth(0.76, 0.68, -0.18, 0.14);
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

      const dims = computeGridDims(r.width, r.height);
      if (Math.abs(dims.w - gridW) > 6 || Math.abs(dims.h - gridH) > 6 || cH.length !== dims.w * dims.h) {
        allocGrid(dims.w, dims.h);
      }
    };
    resize();

    const ro = new ResizeObserver(resize);
    ro.observe(host);

    const stepCloth = () => {
      const r = host.getBoundingClientRect();
      const cellPxX = Math.max(1, r.width / gridW);
      const cellPxY = Math.max(1, r.height / gridH);
      // Weight X vs Y Laplacian inversely by squared physical cell spacing for exact circular wave speed
      const invX2 = 1 / (cellPxX * cellPxX);
      const invY2 = 1 / (cellPxY * cellPxY);
      const invSum = invX2 + invY2;
      const wx = 0.5 * (invX2 / invSum);
      const wy = 0.5 * (invY2 / invSum);

      for (let y = 1; y < gridH - 1; y++) {
        const row = y * gridW;
        for (let x = 1; x < gridW - 1; x++) {
          const i = row + x;
          const avg = (cH[i - 1] + cH[i + 1]) * wx + (cH[i - gridW] + cH[i + gridW]) * wy;
          const lap = avg - cH[i];
          cV[i] = (cV[i] + lap * 0.34 - cH[i] * 0.017) * 0.946;
          cNext[i] = Math.tanh(cH[i] + cV[i]);
        }
      }
      for (let i = 0; i < gridW * gridH; i++) {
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
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gridW, gridH, 0, gl.RGBA, gl.UNSIGNED_BYTE, cPix);
    };

    const mouse = {
      x: 0.56,
      y: 0.54,
      tx: 0.56,
      ty: 0.54,
      lastClientX: 0,
      lastClientY: 0,
      hasLast: false,
    };

    const onMove = (e: PointerEvent) => {
      const r = host.getBoundingClientRect();
      const ux = (e.clientX - r.left) / Math.max(1, r.width);
      const uy = 1.0 - (e.clientY - r.top) / Math.max(1, r.height);
      const px = mouse.hasLast ? mouse.lastClientX : e.clientX;
      const py = mouse.hasLast ? mouse.lastClientY : e.clientY;
      const dxPx = e.clientX - px;
      const dyPx = e.clientY - py;
      const distPx = Math.hypot(dxPx, dyPx);

      mouse.lastClientX = e.clientX;
      mouse.lastClientY = e.clientY;
      mouse.hasLast = true;
      mouse.tx = ux;
      mouse.ty = uy;

      if (!reducedMotion && distPx > 0.5) {
        const steps = Math.max(1, Math.min(7, Math.ceil(distPx / 22)));
        const force = Math.min(0.11, 0.03 + (distPx / Math.max(300, Math.min(r.width, r.height))) * 0.55);
        for (let s = 1; s <= steps; s++) {
          const f = s / steps;
          const sx = (px + dxPx * f - r.left) / Math.max(1, r.width);
          const sy = 1.0 - (py + dyPx * f - r.top) / Math.max(1, r.height);
          pressCloth(sx, sy, force, 0.11);
        }
      }
      onPointerMoveRef.current?.(e.clientX, e.clientY);
    };

    const onDown = (e: PointerEvent) => {
      mouse.lastClientX = e.clientX;
      mouse.lastClientY = e.clientY;
      mouse.hasLast = true;
      if (reducedMotion) return;
      const target = e.target as HTMLElement | null;
      if (target?.closest('button, a, input, .app-frame, .cmd-strip')) return;
      const r = host.getBoundingClientRect();
      const ux = (e.clientX - r.left) / Math.max(1, r.width);
      const uy = 1.0 - (e.clientY - r.top) / Math.max(1, r.height);
      mouse.tx = ux;
      mouse.ty = uy;
      pressCloth(ux, uy, 0.36, 0.15);
    };

    const onResetTouch = () => {
      mouse.hasLast = false;
    };

    host.addEventListener('pointermove', onMove, { passive: true });
    host.addEventListener('pointerdown', onDown, { passive: true });
    host.addEventListener('pointerup', onResetTouch, { passive: true });
    host.addEventListener('pointercancel', onResetTouch, { passive: true });
    host.addEventListener('pointerleave', onResetTouch, { passive: true });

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
        gl.uniform2f(uTexSize, gridW, gridH);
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
      host.removeEventListener('pointerup', onResetTouch);
      host.removeEventListener('pointercancel', onResetTouch);
      host.removeEventListener('pointerleave', onResetTouch);
      gl.deleteTexture(clothTex);
      gl.deleteBuffer(quad);
      gl.deleteProgram(prog);
      gl.deleteShader(vs);
      gl.deleteShader(fs);
    };
  }, [containerRef]);

  return <canvas ref={canvasRef} className="chrome-canvas" aria-hidden="true" />;
};

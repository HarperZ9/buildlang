// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Zain Dana Harper.
//
// host.js: the browser side of BuildLang's `stdlib/web_surface.bld`.
//
// Known gap, kept small on purpose: browsers expose WebGL and the DOM only to
// JavaScript, so a wasm module needs this shim to reach them. Every decision
// (scene, camera, meshes, modifiers, picking, undo, exports, the interface
// markup and its style) lives in viewport.bld. This file only forwards calls.
// Tracked as BuildLang work: buildc should emit this host from the
// `extern "wasm"` block itself.
//
// Conventions this host adds to web_surface:
//   gl_mesh stride 12: position 3, normal 3, colour 3, material 3 (floats).
//   gl_mesh stride 8:  position 3, normal 3, uv 2.   mode 0 triangles, 1 lines.
//   dom_val ids: pointer.x pointer.y pointer.dx pointer.dy pointer.buttons
//     pointer.shift pointer.alt wheel key canvas.w canvas.h dpr
//   dom_on on a file input: the chosen file's bytes are written into the
//     Vec<u8> returned by the export `import_begin(n)` before the handler runs.
//   dom_on element id "window" listens on window.

(function () {
  'use strict';

  const state = {
    exports: null, h: null, canvas: null, gl: null, programs: [null],
    uniforms: new Map(), vao: null, vbo: null, ibo: null, quadVao: null,
    pointer: { x: 0, y: 0, dx: 0, dy: 0, buttons: 0, shift: 0, alt: 0 },
    wheel: 0, key: 0, fileName: '',
  };

  const call = (name, arg) => {
    const fn = state.exports[name];
    if (typeof fn !== 'function') { console.warn('web_surface: no export ' + name); return -1n; }
    return fn(arg);
  };

  function resize() {
    const c = state.canvas;
    if (!c) return;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = Math.max(1, Math.floor(c.clientWidth * dpr));
    const h = Math.max(1, Math.floor(c.clientHeight * dpr));
    if (c.width !== w || c.height !== h) { c.width = w; c.height = h; }
  }

  function compile(gl, type, src) {
    const s = gl.createShader(type);
    gl.shaderSource(s, src);
    gl.compileShader(s);
    if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) {
      console.error('web_surface shader:', gl.getShaderInfoLog(s));
    }
    return s;
  }

  function uniform(prog, name) {
    const key = prog + ':' + name;
    if (!state.uniforms.has(key)) {
      state.uniforms.set(key, state.gl.getUniformLocation(state.programs[prog], name));
    }
    return state.uniforms.get(key);
  }

  function setupEnv(h) {
    state.h = h;
    const str = (p) => h.readStr(p);
    return {
      gl_init(canvasId, w, ht) {
        const c = document.getElementById(str(canvasId));
        if (!c) return -1n;
        state.canvas = c;
        if (w > 0n && ht > 0n) { c.width = Number(w); c.height = Number(ht); }
        const gl = c.getContext('webgl2', { antialias: true, alpha: false });
        if (!gl) return -1n;
        state.gl = gl;
        gl.enable(gl.DEPTH_TEST);
        state.vao = gl.createVertexArray();
        state.vbo = gl.createBuffer();
        state.ibo = gl.createBuffer();
        state.quadVao = gl.createVertexArray();
        new ResizeObserver(resize).observe(c);
        resize();
        return 1n;
      },
      gl_prog(ctx, vs, fs) {
        const gl = state.gl;
        const p = gl.createProgram();
        gl.attachShader(p, compile(gl, gl.VERTEX_SHADER, str(vs)));
        gl.attachShader(p, compile(gl, gl.FRAGMENT_SHADER, str(fs)));
        gl.linkProgram(p);
        if (!gl.getProgramParameter(p, gl.LINK_STATUS)) {
          console.error('web_surface link:', gl.getProgramInfoLog(p));
          return -1n;
        }
        state.programs.push(p);
        return BigInt(state.programs.length - 1);
      },
      gl_fbo() { return 0n; },
      gl_fbo_tex() { return -1n; },
      gl_tex_rgba() { return -1n; },
      gl_bind_tex() { return -1n; },
      gl_instanced() { return -1n; },
      gpu_dispatch() { return -1n; },
      gl_clear(ctx, fbo, r, g, b, a) {
        const gl = state.gl;
        resize();
        gl.bindFramebuffer(gl.FRAMEBUFFER, null);
        gl.viewport(0, 0, state.canvas.width, state.canvas.height);
        gl.clearColor(r, g, b, a);
        gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
        return 0n;
      },
      gl_quad(ctx, prog) {
        const gl = state.gl;
        gl.useProgram(state.programs[Number(prog)]);
        gl.bindVertexArray(state.quadVao);
        gl.depthMask(false);
        gl.disable(gl.DEPTH_TEST);
        gl.drawArrays(gl.TRIANGLES, 0, 3);
        gl.enable(gl.DEPTH_TEST);
        gl.depthMask(true);
        return 0n;
      },
      gl_mesh(ctx, prog, fbo, verts, indices, stride, mode) {
        const gl = state.gl;
        const v = new Float32Array(h.readF64Vec(verts));
        const ix = h.readU32Vec(indices);
        const st = Number(stride);
        if (v.length === 0 || ix.length === 0) return 0n;
        gl.useProgram(state.programs[Number(prog)]);
        gl.bindVertexArray(state.vao);
        gl.bindBuffer(gl.ARRAY_BUFFER, state.vbo);
        gl.bufferData(gl.ARRAY_BUFFER, v, gl.STREAM_DRAW);
        gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, state.ibo);
        gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, ix, gl.STREAM_DRAW);
        const sizes = st === 12 ? [3, 3, 3, 3] : [3, 3, 2];
        let off = 0;
        for (let a = 0; a < 4; a++) {
          if (a < sizes.length) {
            gl.enableVertexAttribArray(a);
            gl.vertexAttribPointer(a, sizes[a], gl.FLOAT, false, st * 4, off * 4);
            off += sizes[a];
          } else {
            gl.disableVertexAttribArray(a);
          }
        }
        gl.drawElements(Number(mode) === 1 ? gl.LINES : gl.TRIANGLES, ix.length, gl.UNSIGNED_INT, 0);
        return BigInt(ix.length);
      },
      gl_u1i(ctx, prog, name, val) {
        state.gl.useProgram(state.programs[Number(prog)]);
        state.gl.uniform1i(uniform(Number(prog), str(name)), Number(val));
        return 0n;
      },
      gl_u1f(ctx, prog, name, x) {
        state.gl.useProgram(state.programs[Number(prog)]);
        state.gl.uniform1f(uniform(Number(prog), str(name)), x);
        return 0n;
      },
      gl_u4f(ctx, prog, name, x, y, z, w) {
        state.gl.useProgram(state.programs[Number(prog)]);
        state.gl.uniform4f(uniform(Number(prog), str(name)), x, y, z, w);
        return 0n;
      },
      dom_text(id, text) {
        const el = document.getElementById(str(id));
        if (el) el.textContent = str(text);
        return el ? 0n : -1n;
      },
      dom_html(id, html) {
        const el = document.getElementById(str(id));
        if (el) el.innerHTML = str(html);
        return el ? 0n : -1n;
      },
      dom_attr(id, attr, value) {
        const key = str(id);
        const el = key === 'root' ? document.documentElement : document.getElementById(key);
        if (!el) return -1n;
        const a = str(attr);
        const v = str(value);
        if (a === 'value') el.value = v; else el.setAttribute(a, v);
        return 0n;
      },
      dom_on(id, eventName, exportFn, tag) {
        const key = str(id);
        const ev = str(eventName);
        const fn = str(exportFn);
        const target = key === 'window' ? window : document.getElementById(key);
        if (!target) return -1n;
        target.addEventListener(ev, (e) => {
          if (e.type === 'wheel') { state.wheel = e.deltaY; e.preventDefault(); }
          if (e.type === 'keydown' || e.type === 'keyup') {
            if (e.target && /INPUT|TEXTAREA|SELECT/.test(e.target.tagName)) return;
            state.key = e.key.length === 1 ? e.key.toUpperCase().charCodeAt(0) : ({ Delete: 127, Backspace: 8, Escape: 27, Enter: 13 }[e.key] || 0);
            state.pointer.shift = e.shiftKey ? 1 : 0;
            if (e.ctrlKey || e.metaKey) state.key += 1000;
          }
          if (typeof e.clientX === 'number' && state.canvas) {
            const r = state.canvas.getBoundingClientRect();
            const x = e.clientX - r.left;
            const y = e.clientY - r.top;
            state.pointer.dx = typeof e.movementX === 'number' ? e.movementX : 0;
            state.pointer.dy = typeof e.movementY === 'number' ? e.movementY : 0;
            state.pointer.x = x / Math.max(1, r.width);
            state.pointer.y = y / Math.max(1, r.height);
            state.pointer.buttons = e.buttons || 0;
            state.pointer.shift = e.shiftKey ? 1 : 0;
            state.pointer.alt = e.altKey ? 1 : 0;
          }
          if (e.type === 'contextmenu') e.preventDefault();
          if (e.type === 'change' && e.target && e.target.type === 'file' && e.target.files.length) {
            const file = e.target.files[0];
            state.fileName = file.name;
            file.arrayBuffer().then((buf) => {
              const bytes = new Uint8Array(buf);
              const handle = call('import_begin', BigInt(bytes.length));
              const words = h.words();
              const ptr = words.getUint32(Number(handle), true);
              h.bytesView().set(bytes, ptr);
              call(fn, BigInt(tag));
              e.target.value = '';
            });
            return;
          }
          if (e.type === 'drop') {
            e.preventDefault();
            const file = e.dataTransfer && e.dataTransfer.files[0];
            if (!file) return;
            file.arrayBuffer().then((buf) => {
              const bytes = new Uint8Array(buf);
              const handle = call('import_begin', BigInt(bytes.length));
              const ptr = h.words().getUint32(Number(handle), true);
              h.bytesView().set(bytes, ptr);
              call(fn, BigInt(tag));
            });
            return;
          }
          if (e.type === 'dragover') { e.preventDefault(); return; }
          call(fn, BigInt(tag));
        }, { passive: false });
        return 0n;
      },
      dom_val(id) {
        const key = str(id);
        const p = state.pointer;
        switch (key) {
          case 'pointer.x': return p.x;
          case 'pointer.y': return p.y;
          case 'pointer.dx': return p.dx;
          case 'pointer.dy': return p.dy;
          case 'pointer.buttons': return p.buttons;
          case 'pointer.shift': return p.shift;
          case 'pointer.alt': return p.alt;
          case 'wheel': return state.wheel;
          case 'key': return state.key;
          case 'canvas.w': return state.canvas ? state.canvas.width : 1;
          case 'canvas.h': return state.canvas ? state.canvas.height : 1;
          case 'dpr': return window.devicePixelRatio || 1;
          default: {
            const el = document.getElementById(key);
            if (!el) return NaN;
            if (el.type === 'checkbox') return el.checked ? 1 : 0;
            if (el.type === 'color') return parseInt(el.value.slice(1), 16);
            return parseFloat(el.value);
          }
        }
      },
      dl_bytes(filename, mime, data) {
        const bytes = h.readBytes(data);
        const blob = new Blob([bytes], { type: str(mime) });
        const a = document.createElement('a');
        a.href = URL.createObjectURL(blob);
        a.download = str(filename);
        document.body.appendChild(a);
        a.click();
        setTimeout(() => { URL.revokeObjectURL(a.href); a.remove(); }, 1000);
        return BigInt(bytes.length);
      },
      raf(exportFn) {
        const fn = str(exportFn);
        const tick = (t) => {
          const rc = call(fn, t);
          if (rc >= 0n) requestAnimationFrame(tick);
        };
        requestAnimationFrame(tick);
        return 0n;
      },
    };
  }

  async function start(wasmUrl) {
    const bytes = await (await fetch(wasmUrl)).arrayBuffer();
    const m = await globalThis.BuildLangWasm.load(bytes, {
      write: (s) => console.log(s),
      setupEnv: (h) => setupEnv(h),
    });
    state.exports = m.exports;
    m.main();
    return m;
  }

  globalThis.WebSurfaceHost = { start };
  const cur = document.currentScript;
  if (cur && cur.dataset && cur.dataset.wasm) {
    start(cur.dataset.wasm).catch((e) => console.error('web_surface boot:', e));
  }
})();

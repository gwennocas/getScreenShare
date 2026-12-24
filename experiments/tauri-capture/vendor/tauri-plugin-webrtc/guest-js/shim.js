// tauri-plugin-webrtc JS shim: peer connections, data channels, transceivers and media.
//
// Installed only when the webview has no native RTCPeerConnection (or when the
// plugin was built with force_shim). Every object is a handle to a resource in
// the Rust engine. Plain ES2020, no dependencies, runs before page scripts.
(() => {
  'use strict';
  const info = window.__TAURI_WEBRTC__ || {};
  // Same-origin iframes (Element Call is embedded as a widget) have no Tauri
  // internals of their own; they use the nearest same-origin ancestor's IPC.
  // Cross-origin frames throw on access and get no shim.
  const T = (() => {
    if (window.__TAURI_INTERNALS__) return window.__TAURI_INTERNALS__;
    try {
      for (let w = window; w !== w.parent;) { w = w.parent; if (w.__TAURI_INTERNALS__) return w.__TAURI_INTERNALS__; }
    } catch { /* cross-origin ancestor */ }
    return null;
  })();
  // Values from the parent realm fail instanceof checks against ours.
  const isArrayBuffer = (v) => Object.prototype.toString.call(v) === '[object ArrayBuffer]';
  if (!T || !info.available) return;
  if (typeof window.RTCPeerConnection === 'function' && !info.force) return;

  const MAX_MESSAGE_SIZE = 262144;
  const enc = new TextEncoder();
  const dec = new TextDecoder();

  function toDom(e) {
    if (e instanceof DOMException || e instanceof TypeError) return e;
    if (e && typeof e === 'object' && e.name) {
      return e.name === 'TypeError' ? new TypeError(e.message) : new DOMException(e.message, e.name);
    }
    return new DOMException(String(e), 'OperationError');
  }
  const invoke = (cmd, args, opts) =>
    T.invoke(`plugin:webrtc|${cmd}`, args, opts).catch((e) => { throw toDom(e); });

  // Minimal ordered channel, wire-compatible with @tauri-apps/api Channel.
  class OrderedChannel {
    constructor(onmessage) {
      let next = 0; let end; const pending = {};
      this.id = T.transformCallback((raw) => {
        const i = raw.index;
        if ('end' in raw) { if (i === next) T.unregisterCallback(this.id); else end = i; return; }
        if (i !== next) { pending[i] = raw.message; return; }
        onmessage(raw.message); next++;
        while (next in pending) { const m = pending[next]; delete pending[next]; onmessage(m); next++; }
        if (next === end) T.unregisterCallback(this.id);
      });
    }
    toJSON() { return `__CHANNEL__:${this.id}`; }
  }

  function defineHandlers(proto, names) {
    for (const name of names) {
      const key = Symbol(name);
      Object.defineProperty(proto, 'on' + name, {
        configurable: true, enumerable: true,
        get() { return this[key] ? this[key].fn : null; },
        set(fn) {
          if (this[key]) this.removeEventListener(name, this[key].wrap);
          this[key] = null;
          if (typeof fn === 'function') {
            const wrap = (e) => fn.call(this, e);
            this[key] = { fn, wrap };
            this.addEventListener(name, wrap);
          }
        },
      });
    }
  }

  class RTCSessionDescription {
    constructor(init = {}) { this.type = init.type; this.sdp = init.sdp || ''; }
    toJSON() { return { type: this.type, sdp: this.sdp }; }
  }

  class RTCIceCandidate {
    constructor(init = {}) {
      if (init.sdpMid == null && init.sdpMLineIndex == null) throw new TypeError('sdpMid and sdpMLineIndex are both null');
      this.candidate = init.candidate || '';
      this.sdpMid = init.sdpMid ?? null;
      this.sdpMLineIndex = init.sdpMLineIndex ?? null;
      this.usernameFragment = init.usernameFragment ?? null;
      const f = this.candidate.replace(/^a=/, '').replace(/^candidate:/, '').split(' ');
      const typIdx = f.indexOf('typ');
      this.foundation = f[0] || null;
      this.component = f[1] === '1' ? 'rtp' : f[1] === '2' ? 'rtcp' : null;
      this.protocol = f[2] ? f[2].toLowerCase() : null;
      this.priority = f[3] ? Number(f[3]) : null;
      this.address = f[4] || null;
      this.port = f[5] ? Number(f[5]) : null;
      this.type = typIdx > 0 ? f[typIdx + 1] : null;
    }
    toJSON() {
      return { candidate: this.candidate, sdpMid: this.sdpMid, sdpMLineIndex: this.sdpMLineIndex, usernameFragment: this.usernameFragment };
    }
  }

  class RTCPeerConnectionIceEvent extends Event {
    constructor(type, init = {}) { super(type, init); this.candidate = init.candidate ?? null; this.url = init.url ?? null; }
  }
  class RTCDataChannelEvent extends Event {
    constructor(type, init = {}) { super(type, init); this.channel = init.channel; }
  }

  const camel = (k) => k.replace(/-([a-z])/g, (_, c) => c.toUpperCase());

  const PC = Symbol('pc');

  class RTCDataChannel extends EventTarget {
    constructor(pc, label, init, handle) {
      super();
      this[PC] = pc;
      this.label = String(label);
      this.ordered = init.ordered ?? true;
      this.maxPacketLifeTime = init.maxPacketLifeTime ?? null;
      this.maxRetransmits = init.maxRetransmits ?? null;
      this.protocol = init.protocol ?? '';
      this.negotiated = !!init.negotiated;
      this.id = init.id ?? null;
      this.readyState = 'connecting';
      this.binaryType = 'arraybuffer';
      this.bufferedAmountLowThreshold = 0;
      this._handle = handle;      // Promise<number> for local channels, number for remote
      this._queued = 0;           // bytes queued in JS or in flight over IPC
      this._engineBuffered = 0;   // last engine-side buffered amount
      this._out = [];             // pending records
      this._inflight = false;
    }
    get bufferedAmount() { return this._queued + this._engineBuffered; }

    send(data) {
      if (this.readyState !== 'open') throw new DOMException('RTCDataChannel is not open', 'InvalidStateError');
      let kind; let bytes;
      if (typeof data === 'string') { kind = 0; bytes = enc.encode(data); }
      else if (isArrayBuffer(data)) { kind = 1; bytes = new Uint8Array(data.slice(0)); }
      else if (ArrayBuffer.isView(data)) { kind = 1; bytes = new Uint8Array(data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength)); }
      else if (data instanceof Blob) {
        // Keep order: reserve a slot now, fill it when the Blob is read.
        const rec = { kind: 1, bytes: null };
        this._out.push(rec);
        this._queued += data.size;
        data.arrayBuffer().then((b) => { rec.bytes = new Uint8Array(b); this._flush(); });
        return;
      }
      else throw new TypeError('unsupported data type');
      if (bytes.byteLength > MAX_MESSAGE_SIZE) throw new TypeError(`message exceeds ${MAX_MESSAGE_SIZE} bytes`);
      this._out.push({ kind, bytes });
      this._queued += bytes.byteLength;
      this._flush();
    }

    async _flush() {
      if (this._inflight) return;
      const ready = [];
      while (this._out.length && this._out[0].bytes) ready.push(this._out.shift());
      if (!ready.length) return;
      this._inflight = true;
      const size = ready.reduce((n, r) => n + 5 + r.bytes.byteLength, 0);
      const body = new Uint8Array(size);
      const dv = new DataView(body.buffer);
      let o = 0; let payloadBytes = 0;
      for (const r of ready) {
        body[o] = r.kind; dv.setUint32(o + 1, r.bytes.byteLength, true); body.set(r.bytes, o + 5);
        o += 5 + r.bytes.byteLength; payloadBytes += r.bytes.byteLength;
      }
      const before = this.bufferedAmount;
      try {
        const pcId = await this[PC]._id;
        const handle = await this._handle;
        this._engineBuffered = await invoke('dc_send', body, { headers: { 'x-pc': String(pcId), 'x-dc': String(handle) } });
      } catch (e) {
        this.dispatchEvent(Object.assign(new Event('error'), { error: toDom(e) }));
      } finally {
        this._queued -= payloadBytes;
        this._inflight = false;
      }
      this._checkLow(before);
      if (this._out.length) this._flush();
    }

    _checkLow(before) {
      const now = this.bufferedAmount;
      if (before > this.bufferedAmountLowThreshold && now <= this.bufferedAmountLowThreshold) {
        this.dispatchEvent(new Event('bufferedamountlow'));
      }
    }

    async _refreshBuffered() {
      const before = this.bufferedAmount;
      try {
        this._engineBuffered = await invoke('dc_buffered_amount', { id: await this[PC]._id, handle: await this._handle });
      } catch { /* closed */ }
      this._checkLow(before);
    }

    close() {
      if (this.readyState === 'closing' || this.readyState === 'closed') return;
      this.readyState = 'closing';
      Promise.all([this[PC]._id, this._handle])
        .then(([id, handle]) => invoke('dc_close', { id, handle }))
        .catch(() => {});
    }

    _onOpen(id) {
      if (id != null) this.id = id;
      if (this.readyState !== 'connecting') return;
      this.readyState = 'open';
      this.dispatchEvent(new Event('open'));
    }
    _onMessage(kind, bytes) {
      if (this.readyState !== 'open') return;
      let data;
      if (kind === 0) data = dec.decode(bytes);
      else if (this.binaryType === 'blob') data = new Blob([bytes]);
      else data = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
      this.dispatchEvent(new MessageEvent('message', { data }));
    }
    _onClose() {
      if (this.readyState === 'closed') return;
      if (this.readyState !== 'closing') { this.readyState = 'closing'; this.dispatchEvent(new Event('closing')); }
      this.readyState = 'closed';
      this.dispatchEvent(new Event('close'));
    }
  }
  defineHandlers(RTCDataChannel.prototype, ['open', 'message', 'close', 'closing', 'error', 'bufferedamountlow']);

  // ================================================================ media
  //
  // Tracks stay native MediaStreamTracks, so the rest of the app (voice
  // messages, level meters, device pickers) keeps working. The page does
  // device I/O; video is coded with WebCodecs (VP8); the engine does transport.

  const CODEC = { vp8: 1, vp9: 2, h264: 3, av1: 4, opus: 10 };
  const MAX_W = 1280; const MAX_H = 720; const MAX_FPS = 30;
  let audioCtx = null;
  const ctx = () => (audioCtx = audioCtx || new AudioContext({ sampleRate: 48000 }));
  // Sem conexão aberta, solta a saída de som: rodando à toa, ela gasta CPU e
  // não deixa a placa de som dormir.
  const restAudio = () => {
    if (audioCtx) (livePeers.size ? audioCtx.resume() : audioCtx.suspend()).catch(() => {});
  };
  const nowUs = () => Math.round(performance.now() * 1000);

  function mediaHost() {
    let el = document.getElementById('__tauri_webrtc_media');
    if (!el) {
      el = document.createElement('div');
      el.id = '__tauri_webrtc_media';
      el.setAttribute('aria-hidden', 'true');
      Object.assign(el.style, { position: 'fixed', left: '-4px', top: '-4px', width: '2px', height: '2px', overflow: 'hidden', opacity: '0.01', pointerEvents: 'none' });
      (document.body || document.documentElement).appendChild(el);
    }
    return el;
  }

  // Sequential IPC for one sender: frames must reach the engine in order.
  // Ordered delivery of encoded frames for one transceiver. Everything that
  // queued while the previous call was in flight goes in the next call, so IPC
  // latency costs delay, not frames.
  class FramePusher {
    constructor(pc, txId, extra) { this.pc = pc; this.txId = txId; this.extra = extra || {}; this.q = []; this.busy = false; this.sent = 0; this.bytes = 0; this.dropped = 0; this.calls = 0; this.ipcMs = 0; }
    push(frame) {
      if (this.q.length >= 50) { // about a second behind: drop the backlog, video asks for a keyframe
        this.dropped += this.q.length; this.q.length = 0; this.onBacklog && this.onBacklog();
        if (!frame.key) return;
      }
      this.q.push(frame); this._pump();
    }
    async _pump() {
      if (this.busy) return; this.busy = true;
      try {
        const id = await this.pc._id;
        while (this.q.length) {
          const frames = this.q.splice(0, this.q.length);
          const body = new Uint8Array(frames.reduce((n, f) => n + 13 + f.data.byteLength, 0));
          const dv = new DataView(body.buffer); let o = 0;
          for (const f of frames) {
            body[o] = f.key ? 1 : 0; dv.setBigUint64(o + 1, BigInt(Math.max(0, Math.round(f.ts))), true);
            dv.setUint32(o + 9, f.data.byteLength, true); body.set(f.data, o + 13); o += 13 + f.data.byteLength;
          }
          const t0 = performance.now();
          await invoke('media_push', body, { headers: { ...this.extra, 'x-pc': String(id), 'x-tx': String(this.txId), 'x-codec': String(frames[0].codec) } });
          this.ipcMs += performance.now() - t0; this.calls++;
          this.sent += frames.length; this.bytes += body.byteLength;
        }
      } catch (e) { /* pc closed */ } finally { this.busy = false; }
    }
  }

  class VideoSendPipe {
    constructor(sender) {
      this.sender = sender; this.track = null; this.video = null; this.encoder = null;
      this.w = 0; this.h = 0; this.forceKey = true; this.lastFrameAt = 0; this.stopped = false;
      this.bitrate = 1_000_000; this.maxBitrate = null; this.scale = 1; this.active = true;
      this.framesEncoded = 0; this.keyFramesEncoded = 0; this.codec = 'vp8';
      this.pusher = new FramePusher(sender._tx._pc, sender._tx._id);
      this.pusher.onBacklog = () => { this.forceKey = true; };
    }
    setTrack(track) {
      if (track === this.track) return;
      this.track = track; this.forceKey = true;
      // Screen content: favour resolution over frame rate, like browsers do.
      let settings = {};
      try { settings = (track && track.getSettings && track.getSettings()) || {}; } catch {}
      this.screen = !!track && (!!settings.displaySurface || track.contentHint === 'detail' || track.contentHint === 'text');
      this.maxW = this.screen ? 1920 : MAX_W; this.maxH = this.screen ? 1080 : MAX_H; this.fps = this.screen ? 15 : MAX_FPS;
      if (this.screen && this.bitrate < 1_500_000) this.bitrate = 1_500_000;
      if (!track) { if (this.video) this.video.srcObject = null; return; }
      if (!this.video) {
        this.video = document.createElement('video');
        this.video.muted = true; this.video.playsInline = true; this.video.autoplay = true;
        mediaHost().appendChild(this.video);
      }
      this.video.srcObject = new MediaStream([track]);
      this.video.play().catch(() => {});
      this._schedule();
    }
    _schedule() {
      if (this.stopped || !this.video) return;
      if (this.video.requestVideoFrameCallback) this.video.requestVideoFrameCallback(() => this._tick());
      else setTimeout(() => this._tick(), 1000 / (this.fps || MAX_FPS));
    }
    _configure(w, h) {
      // Pixel budget from the bitrate: about 0.08 bits per pixel per frame for VP8.
      const budget = Math.max(160 * 120, this.bitrate / ((this.fps || MAX_FPS) * 0.08));
      const bw = Math.min(1, Math.sqrt(budget / (w * h)));
      const s = Math.min(1, (this.maxW || MAX_W) / w, (this.maxH || MAX_H) / h, bw) / this.scale;
      this.w = Math.max(2, Math.round((w * s) / 2) * 2); this.h = Math.max(2, Math.round((h * s) / 2) * 2);
      if (this.encoder && this.encoder.state !== 'closed') this.encoder.close();
      this.encoder = new VideoEncoder({
        output: (chunk) => {
          const data = new Uint8Array(chunk.byteLength); chunk.copyTo(data);
          const key = chunk.type === 'key'; this.framesEncoded++; if (key) this.keyFramesEncoded++;
          this.sender._out({ data, key, ts: chunk.timestamp, codec: CODEC[this.codec], video: true, width: this.w, height: this.h });
        },
        error: (e) => { console.warn('[tauri-webrtc] video encoder', e); this.encoder = null; },
      });
      const bitrate = Math.max(50_000, Math.min(this.bitrate, this.maxBitrate || Infinity));
      const common = { width: this.w, height: this.h, bitrate, framerate: this.fps || MAX_FPS, latencyMode: 'realtime' };
      if (this.codec === 'h264') {
        // Constrained baseline, Annex B (what RTP carries). Level 3.1 up to 720p, 4.0 above.
        const level = this.w * this.h > 1280 * 720 ? '28' : '1f';
        this.encoder.configure({ ...common, codec: `avc1.42e0${level}`, avc: { format: 'annexb' } });
      } else {
        this.encoder.configure({ ...common, codec: 'vp8' });
      }
      this.srcW = w; this.srcH = h; this.forceKey = true;
    }
    _tick() {
      if (this.stopped) return;
      const v = this.video; const t = this.track;
      try {
        const now = performance.now();
        if (t && t.readyState === 'live' && this.active && v.videoWidth && now - this.lastFrameAt >= 1000 / (this.fps || MAX_FPS) - 2) {
          const want = negotiatedVideoCodec(this.sender._tx._pc, this.sender._tx._mid);
          if (want !== this.codec) { this.codec = want; this.srcW = 0; }
          if (!this.encoder || v.videoWidth !== this.srcW || v.videoHeight !== this.srcH) this._configure(v.videoWidth, v.videoHeight);
          if (this.encoder && this.encoder.encodeQueueSize < 3) {
            this.lastFrameAt = now;
            let frame;
            if (!t.enabled) { // disabled tracks send black, like browsers
              const c = this._black || (this._black = document.createElement('canvas'));
              c.width = this.w; c.height = this.h; const x = c.getContext('2d'); x.fillStyle = '#000'; x.fillRect(0, 0, this.w, this.h);
              frame = new VideoFrame(c, { timestamp: nowUs() });
            } else if (this.w === v.videoWidth && this.h === v.videoHeight) {
              frame = new VideoFrame(v, { timestamp: nowUs() });
            } else {
              const c = this._scaled || (this._scaled = document.createElement('canvas'));
              if (c.width !== this.w || c.height !== this.h) { c.width = this.w; c.height = this.h; }
              c.getContext('2d').drawImage(v, 0, 0, this.w, this.h);
              frame = new VideoFrame(c, { timestamp: nowUs() });
            }
            this.encoder.encode(frame, { keyFrame: this.forceKey }); this.forceKey = false; frame.close();
          }
        }
      } catch (e) { console.warn('[tauri-webrtc] video send', e); }
      this._schedule();
    }
    // Follow the engine's bandwidth estimate. A WebCodecs reconfigure forces a
    // keyframe, so only react to real changes and at most every two seconds.
    setBitrate(bps) {
      const b = Math.max(60_000, Math.round(bps));
      const now = performance.now();
      if (Math.abs(b - this.bitrate) / this.bitrate < 0.2 || now - (this._lastRate || 0) < 2000) return;
      this._lastRate = now; this.bitrate = b;
      // Resolution follows the bitrate (see _configure) so low-bandwidth calls stay smooth.
      if (this.encoder) this._configure(this.srcW, this.srcH);
    }
    stop() { this.stopped = true; if (this.encoder && this.encoder.state !== 'closed') this.encoder.close(); if (this.video) { this.video.srcObject = null; this.video.remove(); } }
    stats() { return { mimeType: this.codec === 'h264' ? 'video/H264' : 'video/VP8', framesEncoded: this.framesEncoded, keyFramesEncoded: this.keyFramesEncoded, framesSent: this.pusher.sent, bytesSent: this.pusher.bytes, frameWidth: this.w, frameHeight: this.h, targetBitrate: this.bitrate, framesDropped: this.pusher.dropped, ipcMsPerCall: this.pusher.calls ? +(this.pusher.ipcMs / this.pusher.calls).toFixed(2) : null }; }
  }

  class VideoRecvPipe {
    constructor(tx) {
      this.tx = tx;
      this.canvas = document.createElement('canvas'); this.canvas.width = 2; this.canvas.height = 2;
      this.c2d = this.canvas.getContext('2d');
      this.track = this.canvas.captureStream().getVideoTracks()[0];
      this.decoder = null; this.needKey = true; this.framesReceived = 0; this.framesDecoded = 0; this.bytes = 0; this.keyFramesDecoded = 0;
      this.lastKeyReq = 0; this.decodeMs = 0; this._t0 = new Map();
    }
    _decoder(codec) {
      if (this.decoder && this.decoder.state === 'configured' && this.decCodec === codec) return this.decoder;
      if (this.decoder && this.decoder.state !== 'closed') this.decoder.close();
      this.decCodec = codec;
      this.decoder = new VideoDecoder({
        output: (f) => {
          if (this.canvas.width !== f.displayWidth || this.canvas.height !== f.displayHeight) {
            this.canvas.width = f.displayWidth; this.canvas.height = f.displayHeight;
          }
          this.c2d.drawImage(f, 0, 0); this.framesDecoded++;
          const t0 = this._t0.get(f.timestamp); if (t0) { this.decodeMs += performance.now() - t0; this._t0.delete(f.timestamp); }
          f.close();
        },
        error: (e) => { console.warn('[tauri-webrtc] video decoder', e); this.needKey = true; this._askKey(); },
      });
      // H.264 arrives in Annex B (SPS/PPS in-band), so no description is needed.
      this.decoder.configure({ codec: codec === CODEC.h264 ? 'avc1.42e01f' : 'vp8', optimizeForLatency: true });
      return this.decoder;
    }
    _askKey() {
      const now = performance.now(); if (now - this.lastKeyReq < 500) return; this.lastKeyReq = now;
      this.tx._pc._id.then((id) => invoke('pc_request_keyframe', { id, tx: this.tx._id })).catch(() => {});
    }
    frame(codec, key, ts, data) {
      this.framesReceived++; this.bytes += data.byteLength;
      const t = this.tx.receiver && this.tx.receiver._transform;
      if (t) { t._process({ video: true, key, ts, codec, ssrc: this.tx.receiver._ssrc, pt: 96 }, data); return; }
      this._decode(codec, key, ts, data);
    }
    _decode(codec, key, ts, data) {
      if (codec !== CODEC.vp8 && codec !== CODEC.h264) return;
      if (codec !== this.decCodec) this.needKey = true; // new codec: start at a keyframe
      if (this.needKey && !key) { this._askKey(); return; }
      this.needKey = false; if (key) this.keyFramesDecoded++;
      if (this._t0.size > 120) this._t0.clear(); this._t0.set(ts, performance.now());
      try { this._decoder(codec).decode(new EncodedVideoChunk({ type: key ? 'key' : 'delta', timestamp: ts, data })); }
      catch (e) { this.needKey = true; this.decoder = null; this._askKey(); }
    }
    stop() { if (this.decoder && this.decoder.state !== 'closed') this.decoder.close(); this.track.stop(); }
    stats() { return { mimeType: this.decCodec === CODEC.h264 ? 'video/H264' : this.decCodec === CODEC.vp8 ? 'video/VP8' : undefined, framesReceived: this.framesReceived, framesDecoded: this.framesDecoded, keyFramesDecoded: this.keyFramesDecoded, bytesReceived: this.bytes, frameWidth: this.canvas.width, frameHeight: this.canvas.height, framesPerSecond: this._fps(), framesDropped: Math.max(0, this.framesReceived - this.framesDecoded - 2), totalDecodeTime: this.decodeMs / 1000, packetsReceived: this.framesReceived, packetsLost: 0 }; }
    _fps() {
      const now = performance.now(); const p = this._fpsMark || { t: now, n: this.framesDecoded, v: 0 };
      if (now - p.t >= 900 || !this._fpsMark) this._fpsMark = { t: now, n: this.framesDecoded, v: now > p.t ? ((this.framesDecoded - p.n) * 1000) / (now - p.t) : 0 };
      return this._fpsMark.v;
    }
  }

  // Audio: the page does device I/O through AudioWorklets; the engine runs
  // echo cancellation, noise suppression, AGC, Opus and the playout clock.
  const WORKLET = `
    class Capture extends AudioWorkletProcessor {
      constructor() { super(); this.buf = new Int16Array(960); this.n = 0; }
      process(inputs) {
        const ch = inputs[0];
        if (ch && ch.length) {
          const a = ch[0]; const b = ch[1];
          for (let i = 0; i < a.length; i++) {
            let v = b ? (a[i] + b[i]) * 0.5 : a[i];
            v = v < -1 ? -1 : v > 1 ? 1 : v;
            this.buf[this.n++] = v * 32767;
            if (this.n === 960) { this.port.postMessage(this.buf.buffer, [this.buf.buffer]); this.buf = new Int16Array(960); this.n = 0; }
          }
        }
        return true;
      }
    }
    class Playout extends AudioWorkletProcessor {
      constructor() {
        super();
        this.ring = new Float32Array(96000); this.r = 0; this.w = 0; this.size = 0; this.primed = false;
        this.underruns = 0; this.skipped = 0;
        this.port.onmessage = (e) => {
          const s = new Int16Array(e.data);
          for (let i = 0; i < s.length; i++) {
            if (this.size === this.ring.length) { this.r = (this.r + 1) % this.ring.length; this.size--; }
            this.ring[this.w] = s[i] / 32768; this.w = (this.w + 1) % this.ring.length; this.size++;
          }
          // Drift and burst control: keep latency near 60 ms (interleaved stereo).
          if (this.size > 14400) { const d = this.size - 5760; this.r = (this.r + d) % this.ring.length; this.size -= d; this.skipped += d; }
        };
      }
      process(_, outputs) {
        const [l, right] = outputs[0]; const n = this.ring.length;
        if (!this.primed && this.size >= 5760) this.primed = true;
        for (let i = 0; i < l.length; i++) {
          if (this.primed && this.size > 1) { l[i] = this.ring[this.r]; right[i] = this.ring[(this.r + 1) % n]; this.r = (this.r + 2) % n; this.size -= 2; }
          else { l[i] = 0; right[i] = 0; }
        }
        if (this.primed && this.size < 2) { this.primed = false; this.underruns++; }
        return true;
      }
    }
    registerProcessor('tauri-webrtc-capture', Capture);
    registerProcessor('tauri-webrtc-playout', Playout);
  `;
  // The worklet module loads from a blob: URL. A page whose CSP has no blob:
  // in script-src (Tchap's main window, for one) refuses it; the same two
  // processors then run as ScriptProcessorNodes on the main thread.
  let workletReady = null;
  function audioWorklets() {
    if (!workletReady) {
      const c = ctx();
      const fallback = (why) => { console.info('[tauri-webrtc] AudioWorklet unavailable, using ScriptProcessor:', why); return { c, worklet: false }; };
      workletReady = (c.audioWorklet && !info.noWorklet
        ? c.audioWorklet.addModule(URL.createObjectURL(new Blob([WORKLET], { type: 'application/javascript' }))).then(() => ({ c, worklet: true }), (e) => fallback(e && e.message))
        : Promise.resolve(fallback('not supported')))
        .then((env) => { c.resume().catch(() => {}); return env; });
    }
    return workletReady;
  }
  // ScriptProcessors only run when they reach the destination (WebKit).
  const keepAlive = (c, node) => { const g = c.createGain(); g.gain.value = 0; node.connect(g).connect(c.destination); };
  function captureNode(env) {
    if (env.worklet) return new AudioWorkletNode(env.c, 'tauri-webrtc-capture', { numberOfInputs: 1, numberOfOutputs: 0, channelCount: 2, channelCountMode: 'explicit' });
    const node = env.c.createScriptProcessor(2048, 2, 1);
    const port = { onmessage: null };
    let buf = new Int16Array(960); let n = 0;
    node.onaudioprocess = (e) => {
      const a = e.inputBuffer.getChannelData(0); const b = e.inputBuffer.numberOfChannels > 1 ? e.inputBuffer.getChannelData(1) : null;
      for (let i = 0; i < a.length; i++) {
        let v = b ? (a[i] + b[i]) * 0.5 : a[i];
        v = v < -1 ? -1 : v > 1 ? 1 : v;
        buf[n++] = v * 32767;
        if (n === 960) { if (port.onmessage) port.onmessage({ data: buf.buffer }); buf = new Int16Array(960); n = 0; }
      }
      e.outputBuffer.getChannelData(0).fill(0);
    };
    keepAlive(env.c, node);
    node.port = port;
    return node;
  }
  function playoutNode(env) {
    if (env.worklet) return new AudioWorkletNode(env.c, 'tauri-webrtc-playout', { numberOfInputs: 0, numberOfOutputs: 1, outputChannelCount: [2] });
    const node = env.c.createScriptProcessor(2048, 1, 2);
    const ring = new Float32Array(96000); let r = 0; let w = 0; let size = 0; let primed = false;
    node.port = {
      postMessage(data) {
        const s16 = new Int16Array(data);
        for (let i = 0; i < s16.length; i++) {
          if (size === ring.length) { r = (r + 1) % ring.length; size--; }
          ring[w] = s16[i] / 32768; w = (w + 1) % ring.length; size++;
        }
        // Main-thread callbacks are coarser: allow a deeper buffer than the worklet.
        if (size > 24000) { const d = size - 9600; r = (r + d) % ring.length; size -= d; }
      },
    };
    node.onaudioprocess = (e) => {
      const l = e.outputBuffer.getChannelData(0); const right = e.outputBuffer.getChannelData(1);
      if (!primed && size >= 9600) primed = true;
      for (let i = 0; i < l.length; i++) {
        if (primed && size > 1) { l[i] = ring[r]; right[i] = ring[(r + 1) % ring.length]; r = (r + 2) % ring.length; size -= 2; } else { l[i] = 0; right[i] = 0; }
      }
      if (primed && size < 2) primed = false;
    };
    keepAlive(env.c, node);
    return node;
  }

  class AudioSendPipe {
    constructor(sender) {
      this.sender = sender; this.track = null; this.src = null; this.node = null; this.stopped = false;
      this.q = []; this.busy = false; this.sent = 0; this.bytes = 0; this.silentFrames = 0;
    }
    setTrack(track) {
      if (track === this.track) return;
      this.track = track;
      if (this.src) { try { this.src.disconnect(); } catch {} this.src = null; }
      if (!track) return;
      this._syncProcessing(track);
      audioWorklets().then((env) => {
        if (this.stopped || this.track !== track) return;
        if (!this.node) {
          this.node = captureNode(env);
          this.node.port.onmessage = (e) => this._frame(e.data);
        }
        this.src = env.c.createMediaStreamSource(new MediaStream([track]));
        this.src.connect(this.node);
      }).catch((e) => console.warn('[tauri-webrtc] audio capture', e));
    }
    // Like browsers, process microphone tracks only (echo cancellation, noise
    // suppression, AGC, each as the track's settings say). A track from
    // WebAudio, a canvas or a file goes out untouched.
    _syncProcessing(track) {
      let st = {};
      try { st = (track.getSettings && track.getSettings()) || {}; } catch {}
      const mic = !!st.deviceId || 'echoCancellation' in st;
      const on = (k) => mic && st[k] !== false;
      const tx = this.sender._tx;
      tx._pc._id.then((id) => invoke('pc_audio_processing', {
        id, tx: tx._id, echoCancellation: on('echoCancellation'), noiseSuppression: on('noiseSuppression'), autoGainControl: on('autoGainControl'),
      })).catch(() => {});
    }
    _frame(buf) {
      if (this.stopped || !this.track) return;
      // Disabled tracks send silence, like browsers.
      if (!this.track.enabled || this.track.readyState !== 'live') { new Int16Array(buf).fill(0); this.silentFrames++; }
      if (this.q.length > 10) this.q.splice(0, this.q.length - 5);
      this.q.push(buf); this._pump();
    }
    async _pump() {
      if (this.busy) return; this.busy = true;
      try {
        const id = await this.sender._tx._pc._id;
        while (this.q.length) {
          const bufs = this.q.splice(0, this.q.length);
          const body = new Uint8Array(bufs.reduce((n, b) => n + b.byteLength, 0));
          let o = 0; for (const b of bufs) { body.set(new Uint8Array(b), o); o += b.byteLength; }
          await invoke('audio_push', body, { headers: { 'x-pc': String(id), 'x-tx': String(this.sender._tx._id) } });
          this.sent += bufs.length; this.bytes += body.byteLength;
        }
      } catch (e) { /* closed */ } finally { this.busy = false; }
    }
    stop() { this.stopped = true; if (this.src) try { this.src.disconnect(); } catch {} if (this.node) { this.node.port.onmessage = null; } }
    stats() { return { framesSent: this.sent, silentFrames: this.silentFrames }; }
  }

  class AudioRecvPipe {
    constructor(tx) {
      this.tx = tx; this.framesReceived = 0; this.samples = 0; this.pending = [];
      try {
        const c = ctx();
        this.dest = c.createMediaStreamDestination();
        this.track = this.dest.stream.getAudioTracks()[0];
        audioWorklets().then((env) => {
          this.node = playoutNode(env);
          this.node.connect(this.dest);
          for (const p of this.pending.splice(0)) this.node.port.postMessage(p, [p]);
        }).catch((e) => console.warn('[tauri-webrtc] audio playout', e));
      } catch (e) { this.track = null; }
    }
    pcm(bytes) {
      this.framesReceived++; this.samples += bytes.byteLength / 4;
      const buf = bytes.slice().buffer;
      if (this.node) this.node.port.postMessage(buf, [buf]); else if (this.pending.length < 50) this.pending.push(buf);
    }
    // Encoded Opus arrives here only in transform mode; it goes back to the
    // engine for decoding once the page's transform is done with it.
    frame(codec, key, ts, data) {
      const t = this.tx.receiver && this.tx.receiver._transform;
      if (t) t._process({ video: false, key: true, ts, codec, ssrc: this.tx.receiver._ssrc, pt: 111 }, data);
      else this._decode(codec, key, ts, data);
    }
    _decode(codec, key, ts, data) {
      this.back = this.back || new FramePusher(this.tx._pc, this.tx._id, { 'x-dir': 'recv' });
      this.back.push({ data: data.slice(), key: true, ts, codec });
    }
    stop() { if (this.node) try { this.node.disconnect(); } catch {} if (this.track) this.track.stop(); }
    stats() { return { packetsReceived: this.framesReceived, totalSamplesReceived: this.samples, audioPath: this.node ? (typeof AudioWorkletNode !== 'undefined' && this.node instanceof AudioWorkletNode ? 'worklet' : 'script-processor') : null }; }
  }

  // ================================================ fontes nativas (getScreenShare)
  //
  // Uma faixa nativa só representa na página o que o Rust captura e codifica.
  // Este pipe diz ao Rust para qual sender mandar os quadros e repassa o que
  // foi negociado; nenhum quadro passa pela página.
  class NativeSendPipe {
    constructor(sender) {
      this.native = true; this.sender = sender; this.track = null; this.stopped = false;
      this.active = true; this.maxBitrate = null; this.maxFramerate = null; this.scale = 1; this.forceKey = false;
      this._sent = ''; this._stats = {}; this._busy = false; this._attached = false;
      this._timer = setInterval(() => this._sync(), 100);
    }
    setTrack(track) {
      if (track === this.track) return;
      this.track = track; this._sent = ''; this._stats = {};
      if (track) void this._sync(); else this._detach();
    }
    _params() {
      const tx = this.sender._tx;
      if (tx.kind === 'audio') return negotiatedAnswer(tx._pc, tx._mid) ? { codec: 'opus', active: this.track.enabled, maxBitrate: this.maxBitrate } : null;
      const neg = negotiatedVideo(tx._pc, tx._mid);
      return neg && {
        codec: neg.codec, highProfile: /profile-level-id=64/i.test(neg.fmtp), active: this.active && this.track.enabled,
        maxBitrate: this.maxBitrate, maxFramerate: this.maxFramerate, scaleDown: this.scale, contentHint: this.track.contentHint || '',
      };
    }
    // O que foi negociado muda sem evento próprio no sender, então confere
    // periodicamente e só chama o Rust quando algo mudou.
    async _sync() {
      if (this.stopped || !this.track || this._busy) return;
      const params = this._params(); if (!params) return;
      const track = this.track; const key = JSON.stringify(params);
      if (key === this._sent) return;
      this._busy = true;
      try {
        await invoke('native_attach', { id: await this.sender._tx._pc._id, tx: this.sender._tx._id, source: track.__tauriNative.id, params });
        this._attached = true;
        if (this.track === track) this._sent = key;
        if (this.stopped || !this.track) this._detach();
      } catch (e) { console.warn('[tauri-webrtc] fonte nativa', e); this._sent = key; } finally { this._busy = false; }
    }
    _detach() {
      if (!this._attached) return; this._attached = false;
      this.sender._tx._pc._id.then((id) => invoke('native_detach', { id, tx: this.sender._tx._id })).catch(() => {});
    }
    async refreshStats() {
      if (this.track) try { this._stats = await invoke('native_stats', { source: this.track.__tauriNative.id }); } catch {}
    }
    stop() { this.stopped = true; clearInterval(this._timer); this._detach(); }
    stats() { return { ...this._stats }; }
  }

  const nativeTracks = new WeakSet();
  const nativeTrack = (track, id, settings, extra = {}) => {
    nativeTracks.add(track);
    Object.defineProperty(track, '__tauriNative', { value: { id, ...extra } });
    Object.defineProperty(track, 'getSettings', { value: () => ({ ...settings }) });
    return track;
  };
  // Decodifica em um canvas os mesmos quadros que vão para a sala, e só
  // enquanto a prévia estiver ligada.
  function nativeVideoTrack(id, settings) {
    const pipe = new VideoRecvPipe(null);
    let on = false;
    pipe._askKey = () => {};
    const setPreview = async (enabled) => {
      if (enabled === on) return; on = enabled; pipe.needKey = true;
      const channel = new OrderedChannel((m) => {
        if (!on) return;
        const b = isArrayBuffer(m) ? new Uint8Array(m) : Uint8Array.from(m);
        pipe._decode(b[6], (b[5] & 1) === 1, Number(new DataView(b.buffer).getBigUint64(8, true)), b.subarray(16));
      });
      await invoke('native_preview', { source: id, enabled, channel });
    };
    pipe.canvas.width = Math.max(2, settings.width || 1280); pipe.canvas.height = Math.max(2, settings.height || 720);
    pipe.c2d.fillRect(0, 0, pipe.canvas.width, pipe.canvas.height);
    return nativeTrack(pipe.track, id, settings, { setPreview });
  }
  function nativeAudioTrack(id) {
    const dest = ctx().createMediaStreamDestination();
    return nativeTrack(dest.stream.getAudioTracks()[0], id, { channelCount: 2, sampleRate: 48000 });
  }
  Object.defineProperty(window, '__tauriNativeMedia', { value: Object.freeze({ nativeVideoTrack, nativeAudioTrack }) });

  // ================================================ encoded transforms
  // RTCRtpScriptTransform (the WebKit/Firefox shape of insertable streams),
  // used by LiveKit E2EE. The page's worker receives an `rtctransform` event
  // with readable/writable streams of encoded frames. WebKitGTK workers have
  // no WebRTC globals, so every Worker is started through a small wrapper that
  // loads the polyfill below first. Frames cross to the worker on a
  // MessagePort, tagged so the main thread can match them on the way back.
  const WORKER_POLYFILL = `(() => {
    if (self.RTCTransformEvent) return;
    const base = self.__tauriWorkerUrl;
    if (base) {
      // The worker runs from a blob: wrapper; keep relative URLs resolving
      // against the real script, as they would without the wrapper.
      const real = new URL(base);
      const loc = { href: real.href, origin: real.origin, protocol: real.protocol, host: real.host, hostname: real.hostname,
        port: real.port, pathname: real.pathname, search: real.search, hash: real.hash, toString() { return real.href; } };
      try { Object.defineProperty(self, 'location', { get: () => loc, configurable: true }); } catch {}
      const rel = (u) => { try { return typeof u === 'string' ? new URL(u, real).href : u; } catch { return u; } };
      const f = self.fetch; if (f) self.fetch = (u, o) => f.call(self, u instanceof Request ? u : rel(String(u)), o);
      const is = self.importScripts; if (is) self.importScripts = (...u) => is.apply(self, u.map((x) => rel(String(x))));
      if (self.XMLHttpRequest) { const o = XMLHttpRequest.prototype.open; XMLHttpRequest.prototype.open = function (m, u, ...r) { return o.call(this, m, rel(String(u)), ...r); }; }
    }
    class RTCEncodedVideoFrame {
      constructor(d) { this.type = d.type; this.timestamp = d.timestamp; this.data = d.data; this._m = d.metadata; }
      getMetadata() { return { ...this._m }; }
    }
    class RTCEncodedAudioFrame {
      constructor(d) { this.timestamp = d.timestamp; this.data = d.data; this._m = d.metadata; }
      getMetadata() { return { ...this._m }; }
    }
    class RTCRtpScriptTransformer extends EventTarget {
      constructor(port, options) {
        super(); this.options = options; this._port = port;
        const tags = new WeakMap();
        this.readable = new ReadableStream({
          start(c) {
            port.onmessage = (e) => {
              const d = e.data;
              if (d.kf) return;
              const f = d.video ? new RTCEncodedVideoFrame(d) : new RTCEncodedAudioFrame(d);
              tags.set(f, d.tag); c.enqueue(f);
            };
          },
        });
        this.writable = new WritableStream({
          write(f) {
            const tag = tags.get(f);
            if (tag === undefined) return; // frames must come from our readable
            const data = f.data instanceof ArrayBuffer ? f.data : new Uint8Array(f.data).slice().buffer;
            port.postMessage({ tag, data }, [data]);
          },
        });
      }
      generateKeyFrame() { this._port.postMessage({ kf: 'generate' }); return Promise.resolve(); }
      sendKeyFrameRequest() { this._port.postMessage({ kf: 'request' }); return Promise.resolve(); }
    }
    class RTCTransformEvent extends Event {
      constructor(type, init) { super(type, init); this.transformer = init && init.transformer; }
    }
    let handler = null;
    Object.defineProperty(self, 'onrtctransform', {
      configurable: true,
      get: () => handler,
      set: (v) => { if (handler) self.removeEventListener('rtctransform', handler); handler = typeof v === 'function' ? v : null; if (handler) self.addEventListener('rtctransform', handler); },
    });
    Object.assign(self, { RTCTransformEvent, RTCEncodedVideoFrame, RTCEncodedAudioFrame, RTCRtpScriptTransformer });
    self.addEventListener('message', (e) => {
      const d = e.data;
      if (!d || d.__tauriRtcTransform !== 1) return;
      e.stopImmediatePropagation();
      const transformer = new RTCRtpScriptTransformer(d.port, d.options);
      self.dispatchEvent(new RTCTransformEvent('rtctransform', { transformer }));
    });
  })();`;
  // The wrapper loads the polyfill from a blob: URL inside the worker, which
  // script-src must allow. Under a CSP that refuses blob: scripts (Tchap's
  // main window), wrapping would break every worker, so workers stay native
  // there. The probe waits for the DOM so a <meta> CSP is already in force;
  // workers created before it settles are left native.
  let blobScripts = false;
  const probeBlobScripts = () => {
    import(URL.createObjectURL(new Blob(['export {};'], { type: 'text/javascript' })))
      .then(() => { blobScripts = true; }, () => {
        // No transforms without the worker polyfill: say so, like a browser
        // without RTCRtpScriptTransform, rather than stall media in a worker.
        blobScripts = false;
        try { delete window.RTCRtpScriptTransform; if (NativeWorker) window.Worker = NativeWorker; } catch {}
      });
  };
  try {
    if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', probeBlobScripts, { once: true });
    else probeBlobScripts();
  } catch { /* no dynamic import */ }
  const NativeWorker = window.Worker;
  const TauriWorker = NativeWorker && info.wrapWorkers !== false ? class Worker extends NativeWorker {
    constructor(url, options) {
      let wrapped = null;
      if (blobScripts) try {
        const real = new URL(String(url), document.baseURI).href;
        // blob: workers (bundler inline workers) are wrapped too. Bundlers revoke
        // the URL right after construction, so read it now and load a copy.
        let load = real;
        if (real.startsWith('blob:')) {
          const x = new XMLHttpRequest(); x.open('GET', real, false); x.send();
          load = URL.createObjectURL(new Blob([x.responseText], { type: 'text/javascript' }));
        }
        // Imports evaluate in order, so the polyfill (with the real URL baked
        // in) runs before the worker script defines its handlers.
        const poly = URL.createObjectURL(new Blob([`self.__tauriWorkerUrl = ${JSON.stringify(real)};\n${WORKER_POLYFILL}`], { type: 'text/javascript' }));
        const src = options && options.type === 'module'
          ? `import ${JSON.stringify(poly)};\nimport ${JSON.stringify(load)};\n`
          : `importScripts(${JSON.stringify(poly)});\nimportScripts(${JSON.stringify(load)});\n`;
        wrapped = URL.createObjectURL(new Blob([src], { type: 'text/javascript' }));
      } catch { wrapped = null; }
      if (wrapped) {
        try { super(wrapped, options); wrappedWorkers.add(this); return; } catch (e) { console.warn('[tauri-webrtc] worker wrapper refused, transforms unavailable in it', e); }
      }
      super(url, options);
    }
  } : null;

  const wrappedWorkers = new WeakSet();
  let transformSsrc = 0x1000;
  class RTCRtpScriptTransform {
    constructor(worker, options, transfer) {
      if (!worker || typeof worker.postMessage !== 'function') throw new TypeError('RTCRtpScriptTransform needs a Worker');
      if (!wrappedWorkers.has(worker)) throw new DOMException('this worker was started without encoded-transform support', 'NotSupportedError');
      const ch = new MessageChannel();
      this._port = ch.port1; this._pending = new Map(); this._seq = 0; this._sink = null; this._owner = null;
      this._port.onmessage = (e) => {
        const m = e.data;
        if (m.kf) { if (this._owner && this._owner._onTransformKeyFrame) this._owner._onTransformKeyFrame(m.kf); return; }
        const meta = this._pending.get(m.tag);
        if (!meta) return;
        this._pending.delete(m.tag);
        if (this._sink) this._sink(meta, new Uint8Array(m.data));
      };
      worker.postMessage({ __tauriRtcTransform: 1, port: ch.port2, options }, [ch.port2, ...(transfer || [])]);
    }
    // meta: { video, key, ts (µs), codec, ssrc, pt }
    _process(meta, bytes) {
      const tag = ++this._seq;
      this._pending.set(tag, meta);
      if (this._pending.size > 600) this._pending.delete(this._pending.keys().next().value); // frames the transform dropped
      const data = bytes.slice().buffer;
      const clock = meta.video ? 90 : 48;
      const rtpTimestamp = Math.floor((meta.ts * clock) / 1000) % 0x100000000;
      const metadata = {
        synchronizationSource: meta.ssrc, payloadType: meta.pt, contributingSources: [], rtpTimestamp,
        mimeType: meta.video ? (meta.codec === CODEC.h264 ? 'video/H264' : 'video/VP8') : 'audio/opus',
      };
      if (meta.video) Object.assign(metadata, { frameId: tag, dependencies: [], width: meta.width || 0, height: meta.height || 0, spatialIndex: 0, temporalIndex: 0 });
      this._port.postMessage({ tag, video: meta.video, type: meta.video ? (meta.key ? 'key' : 'delta') : undefined, timestamp: rtpTimestamp, data, metadata }, [data]);
    }
    _detach() { this._sink = null; this._owner = null; }
  }
  const nextSsrc = () => (transformSsrc = (transformSsrc * 1103515245 + 12345) >>> 0) || 1;

  const AUDIO_CAPS = { codecs: [{ mimeType: 'audio/opus', clockRate: 48000, channels: 2, sdpFmtpLine: 'minptime=10;useinbandfec=1' }], headerExtensions: [] };
  // H.264 goes through WebCodecs, which in WebKitGTK depends on the GStreamer
  // plugins installed (openh264, x264, a hardware encoder). Probe once; offer
  // H.264 only when both encode and decode work. Profiles match the engine's.
  const H264_PROFILES = ['42e01f', '42001f', '4d001f', '64001f'];
  const h264Fmtp = (p) => `level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=${p}`;
  const videoCodecs = ['vp8'];
  const videoProbe = (async () => {
    try {
      if (typeof VideoEncoder === 'undefined' || typeof VideoDecoder === 'undefined' || info.h264 === false) return;
      const enc = await VideoEncoder.isConfigSupported({ codec: 'avc1.42e01f', width: 640, height: 360, bitrate: 1_000_000, framerate: 30, latencyMode: 'realtime', avc: { format: 'annexb' } });
      const dec = await VideoDecoder.isConfigSupported({ codec: 'avc1.42e01f' });
      if (enc.supported && dec.supported) videoCodecs.push('h264');
    } catch { /* VP8 only */ }
  })();
  const VIDEO_CAPS = () => ({
    codecs: [
      { mimeType: 'video/VP8', clockRate: 90000 },
      ...(videoCodecs.includes('h264') ? H264_PROFILES.map((p) => ({ mimeType: 'video/H264', clockRate: 90000, sdpFmtpLine: h264Fmtp(p) })) : []),
      { mimeType: 'video/rtx', clockRate: 90000 },
    ],
    headerExtensions: [],
  });
  const capabilities = (kind) => (kind === 'audio' ? structuredClone(AUDIO_CAPS) : kind === 'video' ? VIDEO_CAPS() : null);

  const negotiatedAnswer = (pc, mid) => {
    const answer = [pc._currentLocal, pc._currentRemote].find((d) => d && d.type === 'answer');
    if (!answer || mid == null) return null;
    return answer.sdp.split(/\r?\nm=/).map((x) => x.split(/\r?\n/)).find((lines) => lines.includes(`a=mid:${mid}`)) || null;
  };
  // Como negotiatedVideoCodec, mas null antes da resposta e com o fmtp. Quem
  // codifica é o Rust, então não depende do que o WebCodecs oferece.
  function negotiatedVideo(pc, mid) {
    const sec = negotiatedAnswer(pc, mid);
    if (!sec) return null;
    for (const pt of sec[0].split(' ').slice(3)) {
      const map = sec.find((l) => l.startsWith(`a=rtpmap:${pt} `));
      const codec = map && map.split(' ')[1].split('/')[0].toLowerCase();
      if (codec === 'vp8' || codec === 'h264') return { codec, fmtp: (sec.find((l) => l.startsWith(`a=fmtp:${pt} `)) || '').replace(/^\S+ /, '') };
    }
    return null;
  }

  // The codec this transceiver sends: the answerer's first video codec we can
  // encode on the m-line (JSEP: the answer's order decides).
  function negotiatedVideoCodec(pc, mid) {
    const answer = [pc._currentLocal, pc._currentRemote].find((d) => d && d.type === 'answer');
    if (!answer || mid == null) return 'vp8';
    const sec = answer.sdp.split(/\r?\nm=/).map((x) => x.split(/\r?\n/)).find((lines) => lines.includes(`a=mid:${mid}`));
    if (!sec) return 'vp8';
    const names = {};
    for (const l of sec) { const m = /^a=rtpmap:(\d+) ([^/]+)\//.exec(l); if (m) names[m[1]] = m[2].toLowerCase(); }
    for (const pt of sec[0].split(' ').slice(3)) {
      const n = names[pt];
      if (n === 'vp8' || (n === 'h264' && videoCodecs.includes('h264'))) return n;
    }
    return 'vp8';
  }

  class RTCDTMFToneChangeEvent extends Event {
    constructor(type, init = {}) { super(type, init); this.tone = init.tone ?? ''; }
  }
  const DTMF_EVENT = { 0: 0, 1: 1, 2: 2, 3: 3, 4: 4, 5: 5, 6: 6, 7: 7, 8: 8, 9: 9, '*': 10, '#': 11, A: 12, B: 13, C: 14, D: 15 };
  // Whether the answer negotiated telephone-event on this m-line.
  function negotiatedDtmf(pc, mid) {
    const answer = [pc._currentLocal, pc._currentRemote].find((d) => d && d.type === 'answer');
    if (!answer || mid == null) return false;
    const sec = answer.sdp.split(/\r?\nm=/).map((x) => x.split(/\r?\n/)).find((lines) => lines.includes(`a=mid:${mid}`));
    return !!sec && sec.some((l) => /^a=rtpmap:\d+ telephone-event\//i.test(l));
  }

  class RTCDTMFSender extends EventTarget {
    constructor(sender) { super(); this._sender = sender; this._buffer = ''; this._duration = 100; this._gap = 70; this._running = false; this._timer = null; }
    get toneBuffer() { return this._buffer; }
    get canInsertDTMF() {
      const tx = this._sender._tx;
      const cur = tx._currentDirection;
      return !tx._stopping && !tx._pc._closed && !!this._sender.track && (cur === 'sendrecv' || cur === 'sendonly') && negotiatedDtmf(tx._pc, tx._mid);
    }
    insertDTMF(tones, duration = 100, interToneGap = 70) {
      const tx = this._sender._tx;
      // Steps 3-4: a stopped transceiver or a sender that cannot send DTMF.
      if (tx._stopping) throw new DOMException('transceiver is stopped', 'InvalidStateError');
      if (!this.canInsertDTMF) throw new DOMException('cannot insert DTMF', 'InvalidStateError');
      tones = String(tones);
      // Step 6: only 0-9, A-D, #, * and the pause ",".
      if (/[^0-9A-D#*,]/i.test(tones)) throw new DOMException('invalid DTMF tone', 'InvalidCharacterError');
      this._buffer = tones.toUpperCase();
      this._duration = Math.min(6000, Math.max(40, Number(duration) | 0 || 100));
      this._gap = Math.min(6000, Math.max(30, Number(interToneGap) | 0 || 70));
      if (this._buffer === '') return; // step 10 keeps a running task, which then ends
      if (!this._running) { this._running = true; this._timer = setTimeout(() => this._playout(), 0); }
    }
    // The "playout task" of the specification.
    _playout() {
      const tx = this._sender._tx;
      if (tx._stopping || tx._pc._closed) { this._running = false; return; }
      if (this._buffer === '') {
        this._running = false;
        this.dispatchEvent(new RTCDTMFToneChangeEvent('tonechange', { tone: '' }));
        return;
      }
      const tone = this._buffer[0];
      this._buffer = this._buffer.slice(1);
      if (tone === ',') {
        this._timer = setTimeout(() => this._playout(), 2000);
      } else {
        const duration = this._duration;
        tx._pc._id.then((id) => invoke('pc_insert_dtmf', { id, tx: tx._id, event: DTMF_EVENT[tone], durationMs: duration })).catch(() => {});
        this._timer = setTimeout(() => this._playout(), duration + this._gap);
      }
      this.dispatchEvent(new RTCDTMFToneChangeEvent('tonechange', { tone }));
    }
    _stop() { clearTimeout(this._timer); this._running = false; this._buffer = ''; }
  }
  defineHandlers(RTCDTMFSender.prototype, ['tonechange']);

  class RTCRtpSender {
    constructor(tx, track) {
      this._tx = tx; this.track = track || null; this.transport = null; this.rtcpTransport = null;
      this._everSent = !!track;
      this.dtmf = tx.kind === 'audio' ? new RTCDTMFSender(this) : null;
      this._params = { transactionId: '', encodings: [{ active: true }], codecs: [], headerExtensions: [], rtcp: { cname: '', reducedSize: true }, degradationPreference: 'balanced' };
      this._pipe = null;
    }
    _setTrack(track) {
      this.track = track || null; if (track) this._everSent = true;
      const native = !!track && nativeTracks.has(track);
      if (this._pipe && track && !!this._pipe.native !== native) { this._pipe.stop(); this._pipe = null; }
      if (!this._pipe && track) {
        this._pipe = native ? new NativeSendPipe(this) : this._tx.kind === 'video' ? new VideoSendPipe(this) : new AudioSendPipe(this);
        if (this._tx.kind === 'video' || native) this.setParameters(this._params).catch(() => {}); // sendEncodings from addTransceiver
      }
      if (this._pipe) this._pipe.setTrack(this.track);
    }
    get transform() { return this._transform || null; }
    set transform(t) {
      if (t != null && !(t instanceof RTCRtpScriptTransform)) throw new TypeError('transform must be an RTCRtpScriptTransform');
      if (t && t._owner && t._owner !== this) throw new DOMException('transform is already in use', 'InvalidStateError');
      if (this._transform && this._transform !== t) this._transform._detach();
      this._transform = t || null; this._ssrc = this._ssrc || nextSsrc();
      if (t) { t._owner = this; t._sink = (meta, data) => this._send(meta, data); }
      if (this._tx.kind === 'audio') this._tx._syncTransform();
    }
    // An encoded frame from our video encoder or the engine's Opus encoder.
    _out(f) {
      const t = this._transform;
      if (t) t._process({ video: f.video, key: f.key, ts: f.ts, codec: f.codec, ssrc: this._ssrc, pt: f.video ? 96 : 111, width: f.width, height: f.height }, f.data);
      else this._send(f, f.data);
    }
    _send(meta, data) {
      if (this._tx.kind === 'video') { if (this._pipe) this._pipe.pusher.push({ data, key: meta.key, ts: meta.ts, codec: meta.codec }); return; }
      this._encPusher = this._encPusher || new FramePusher(this._tx._pc, this._tx._id);
      this._encPusher.push({ data, key: true, ts: meta.ts, codec: meta.codec });
    }
    _onTransformKeyFrame() { if (this._pipe && this._tx.kind === 'video') this._pipe.forceKey = true; }
    async replaceTrack(track) {
      if (this._tx._pc._closed) throw new DOMException('RTCPeerConnection is closed', 'InvalidStateError');
      if (track && track.kind !== this._tx.kind) throw new TypeError('track kind does not match the sender');
      if (this._tx._stopping) throw new DOMException('transceiver is stopped', 'InvalidStateError');
      this._setTrack(track);
    }
    getParameters() { return structuredClone({ ...this._params, transactionId: String(Math.random()).slice(2), codecs: capabilities(this._tx.kind).codecs }); }
    async setParameters(p) {
      if (!p || !Array.isArray(p.encodings)) throw new TypeError('encodings are required');
      this._params.encodings = p.encodings.map((e) => ({ ...e }));
      // We send one layer. With simulcast encodings, it is the best active one.
      const act = p.encodings.filter((e) => e.active !== false);
      const e0 = (act.length ? act : p.encodings).reduce((best, e) => ((e.scaleResolutionDownBy || 1) < (best.scaleResolutionDownBy || 1) ? e : best), (act[0] || p.encodings[0] || {}));
      if (this._pipe && (this._tx.kind === 'video' || this._pipe.native)) {
        this._pipe.active = e0.active !== false;
        this._pipe.maxFramerate = e0.maxFramerate || null;
        this._pipe.maxBitrate = e0.maxBitrate || null;
        const sc = e0.scaleResolutionDownBy || 1;
        if (sc !== this._pipe.scale) { this._pipe.scale = sc; this._pipe.srcW = 0; }
      }
    }
    setStreams(...streams) {
      this._tx._streamIds = streams.map((s) => s.id);
      this._tx._pc._syncTx(this._tx); this._tx._pc._updateNegotiationNeeded();
    }
    async getStats() { return this._tx._pc._statsFor(this._tx, 'outbound-rtp'); }
    static getCapabilities(kind) { return capabilities(kind); }
  }

  class RTCRtpReceiver {
    constructor(tx) {
      this._tx = tx; this.transport = null; this.rtcpTransport = null; this.jitterBufferTarget = null;
      this._pipe = tx.kind === 'video' ? new VideoRecvPipe(tx) : new AudioRecvPipe(tx);
      this.track = this._pipe.track;
    }
    get transform() { return this._transform || null; }
    set transform(t) {
      if (t != null && !(t instanceof RTCRtpScriptTransform)) throw new TypeError('transform must be an RTCRtpScriptTransform');
      if (t && t._owner && t._owner !== this) throw new DOMException('transform is already in use', 'InvalidStateError');
      if (this._transform && this._transform !== t) this._transform._detach();
      this._transform = t || null; this._ssrc = this._ssrc || nextSsrc();
      if (t) { t._owner = this; t._sink = (meta, data) => this._pipe._decode(meta.codec, meta.key, meta.ts, data); }
      if (this._tx.kind === 'audio') this._tx._syncTransform();
      else if (t) this._pipe._askKey(); // decoding restarts with the transformed stream
    }
    _onTransformKeyFrame() { if (this._pipe._askKey) this._pipe._askKey(); }
    getContributingSources() { return []; }
    getSynchronizationSources() { return []; }
    getParameters() { return { codecs: capabilities(this._tx.kind).codecs, headerExtensions: [], rtcp: { cname: '', reducedSize: true } }; }
    async getStats() { return this._tx._pc._statsFor(this._tx, 'inbound-rtp'); }
    static getCapabilities(kind) { return capabilities(kind); }
  }

  const DIRECTIONS = ['sendrecv', 'sendonly', 'recvonly', 'inactive'];
  class RTCRtpTransceiver {
    constructor(pc, { id, kind, direction, streamIds, senderTrackId, fromAddTrack, createdByRemote, track }) {
      this._pc = pc; this._id = id; this.kind = kind;
      this._direction = direction; this._streamIds = streamIds || [];
      this._senderTrackId = senderTrackId || (crypto.randomUUID ? crypto.randomUUID() : String(Math.random()).slice(2));
      this._fromAddTrack = !!fromAddTrack; this._createdByRemote = !!createdByRemote;
      this._mid = null; this._currentDirection = null; this._negotiatedDirection = null;
      this._stopping = false; this._stopped = false; this._receiving = false; this._recvStreams = [];
      this._remote = { dir: null, streams: [], track: null };
      this.sender = new RTCRtpSender(this, null);
      this.receiver = new RTCRtpReceiver(this);
      if (track) this.sender._setTrack(track);
      this._codecPrefs = null;
    }
    get mid() { return this._mid; }
    get currentDirection() { return this._stopped ? 'stopped' : this._currentDirection; }
    get direction() { return this._stopping ? 'stopped' : this._direction; }
    set direction(d) {
      if (!DIRECTIONS.includes(d)) throw new TypeError(`invalid direction ${d}`);
      if (this._stopping) throw new DOMException('transceiver is stopped', 'InvalidStateError');
      if (d === this._direction) return;
      this._direction = d; this._pc._syncTx(this); this._pc._updateNegotiationNeeded();
    }
    get stopped() { return this._stopped; }
    stop() {
      if (this._pc._closed) throw new DOMException('RTCPeerConnection is closed', 'InvalidStateError');
      if (this._stopping) return;
      this._stopping = true;
      if (this.sender._pipe) this.sender._pipe.stop();
      if (this.sender.dtmf) this.sender.dtmf._stop();
      this.sender.track = null;
      this.receiver._pipe.stop();
      this._pc._removeRemoteTrack(this);
      this._pc._syncTx(this); this._pc._updateNegotiationNeeded();
    }
    setCodecPreferences(codecs) {
      const caps = capabilities(this.kind).codecs;
      const same = (a, b) => String(a.mimeType).toLowerCase() === b.mimeType.toLowerCase() && (a.sdpFmtpLine || '') === (b.sdpFmtpLine || '');
      for (const c of codecs || []) {
        if (!caps.some((k) => same(c, k) || (!c.sdpFmtpLine && String(c.mimeType).toLowerCase() === k.mimeType.toLowerCase()))) {
          throw new DOMException(`unsupported codec ${c.mimeType}`, 'InvalidModificationError');
        }
      }
      this._codecPrefs = codecs && codecs.length ? codecs.map((c) => ({ mimeType: String(c.mimeType), sdpFmtpLine: c.sdpFmtpLine || null })) : null;
      this._pc._syncTx(this);
    }
    _syncTransform() {
      const send = !!this.sender._transform; const recv = !!this.receiver._transform;
      this._pc._id.then((id) => invoke('pc_set_transform', { id, tx: this._id, send, recv })).catch(() => {});
    }
    _spec() {
      return {
        id: this._id, kind: this.kind, direction: this._stopping ? 'stopped' : this._direction,
        streamIds: this._streamIds, senderTrackId: this._senderTrackId, fromAddTrack: this._fromAddTrack, stopped: this._stopping,
        codecPreferences: (this._codecPrefs || []).filter((c) => !/\/(rtx|red|ulpfec|flexfec)/i.test(c.mimeType)),
      };
    }
  }

  class RTCTrackEvent extends Event {
    constructor(type, init = {}) {
      super(type, init);
      this.receiver = init.receiver; this.track = init.track; this.streams = init.streams || []; this.transceiver = init.transceiver;
    }
  }

  function trackEvent(type, track) {
    try { return new MediaStreamTrackEvent(type, { track }); } catch { return Object.assign(new Event(type), { track }); }
  }

  // ======================================================= peer connection

  // Close this frame's connections when it goes away: an iframe's peers
  // would otherwise outlive it in the engine until the window reloads.
  const livePeers = new Set();
  window.addEventListener('pagehide', (e) => { if (!e.persisted) for (const pc of [...livePeers]) { try { pc.close(); } catch {} } });

  class RTCPeerConnection extends EventTarget {
    constructor(configuration = {}) {
      super();
      livePeers.add(this); restAudio();
      this._config = {
        iceServers: (configuration.iceServers || []).map((s) => ({ urls: s.urls ?? s.url, username: s.username, credential: s.credential })),
        iceTransportPolicy: configuration.iceTransportPolicy || 'all',
        bundlePolicy: configuration.bundlePolicy || 'max-bundle',
        rtcpMuxPolicy: 'require',
      };
      this.signalingState = 'stable';
      this.iceGatheringState = 'new';
      this.iceConnectionState = 'new';
      this.connectionState = 'new';
      this.canTrickleIceCandidates = null;
      this._local = null; this._remote = null;
      this._currentLocal = null; this._currentRemote = null;
      this._channels = new Map();   // handle -> RTCDataChannel
      this._orphans = new Map();    // handle -> [events] that arrived before registration
      this._txs = new Map();        // id -> RTCRtpTransceiver, in creation order
      this._nextTx = 1;
      this._trackStreams = new Map(); // remote msid stream id -> MediaStream
      this._closed = false;
      this._chain = Promise.resolve();
      this._opsPending = 0;
      this._negotiationNeeded = false;
      this._nnFired = false;
      this._pendingDataNegotiation = false;
      const channel = new OrderedChannel((m) => this._onEngine(m));
      this._id = videoProbe.then(() => invoke('pc_create', { config: { ...this._config, videoCodecs: videoCodecs.slice() }, channel }));
      this._id.catch(() => {});
    }

    get localDescription() { return this._local; }
    get remoteDescription() { return this._remote; }
    get currentLocalDescription() { return this._currentLocal; }
    get currentRemoteDescription() { return this._currentRemote; }
    get pendingLocalDescription() { return this.signalingState === 'stable' ? null : this._local; }
    get pendingRemoteDescription() { return this.signalingState === 'stable' ? null : this._remote; }
    get sctp() { return this._remote ? { maxMessageSize: MAX_MESSAGE_SIZE, maxChannels: 65535, state: this.connectionState === 'connected' ? 'connected' : 'connecting', transport: null } : null; }

    getConfiguration() { return { ...this._config }; }
    setConfiguration(c) { if (c && c.iceServers) this._config.iceServers = c.iceServers; }

    _check() { if (this._closed) throw new DOMException('RTCPeerConnection is closed', 'InvalidStateError'); }
    _enqueue(fn) {
      if (this._closed) return Promise.reject(new DOMException('RTCPeerConnection is closed', 'InvalidStateError'));
      this._opsPending++;
      const p = this._chain.then(fn).finally(() => {
        if (--this._opsPending === 0) setTimeout(() => this._maybeFireNegotiationNeeded(), 0);
      });
      this._chain = p.catch(() => {});
      return p;
    }
    _setSignaling(s) {
      if (this.signalingState === s) return;
      this.signalingState = s;
      this.dispatchEvent(new Event('signalingstatechange'));
      if (s === 'stable') { this._negotiationNeeded = false; this._updateNegotiationNeeded(); }
      if (s === 'stable') this._releaseStableWaiters();
    }

    // ---- negotiation-needed (W3C "check if negotiation is needed") ----
    _hasSctp() {
      const has = (d) => d && /\r?\nm=application /.test('\n' + d.sdp);
      return has(this._currentLocal) || has(this._currentRemote) || has(this._local);
    }
    _needsNegotiation() {
      if (this._pendingDataNegotiation && !this._hasSctp()) return true;
      for (const t of this._txs.values()) {
        if (t._stopping && t._mid && !t._stopped) return true;
        if (t._stopping) continue;
        if (!t._mid) return true;
        if (t._negotiatedDirection !== null && t._direction !== t._negotiatedDirection) return true;
      }
      return false;
    }
    _updateNegotiationNeeded() {
      if (this._closed) return;
      setTimeout(() => this._maybeFireNegotiationNeeded(), 0);
    }
    _maybeFireNegotiationNeeded() {
      if (this._closed || this._opsPending > 0 || this.signalingState !== 'stable') return;
      if (!this._needsNegotiation()) { this._negotiationNeeded = false; this._nnFired = false; return; }
      if (this._negotiationNeeded && this._nnFired) return;
      this._negotiationNeeded = true; this._nnFired = true;
      this.dispatchEvent(new Event('negotiationneeded'));
    }

    // ---- transceivers ----
    _syncTx(t) {
      const spec = t._spec();
      this._enqueue(async () => invoke('pc_upsert_transceiver', { id: await this._id, spec })).catch(() => {});
    }
    _addTransceiverInternal(kind, init) {
      const t = new RTCRtpTransceiver(this, { id: this._nextTx++, kind, ...init });
      this._txs.set(t._id, t);
      this._syncTx(t);
      return t;
    }
    getTransceivers() { return [...this._txs.values()]; }
    getSenders() { return this.getTransceivers().filter((t) => !t._stopped).map((t) => t.sender); }
    getReceivers() { return this.getTransceivers().filter((t) => !t._stopped).map((t) => t.receiver); }

    addTrack(track, ...streams) {
      this._check();
      if (!track || (track.kind !== 'audio' && track.kind !== 'video')) throw new TypeError('addTrack needs a MediaStreamTrack');
      if (this.getSenders().some((s) => s.track === track)) throw new DOMException('track already added', 'InvalidAccessError');
      const streamIds = streams.map((s) => s.id);
      const reuse = this.getTransceivers().find((t) => !t._stopping && t.kind === track.kind && !t.sender.track && !t.sender._everSent
        && !(t._currentDirection && (t._currentDirection === 'sendrecv' || t._currentDirection === 'sendonly')));
      if (reuse) {
        reuse._streamIds = streamIds;
        reuse.sender._setTrack(track);
        if (reuse._direction === 'recvonly') reuse._direction = 'sendrecv';
        else if (reuse._direction === 'inactive') reuse._direction = 'sendonly';
        this._syncTx(reuse); this._updateNegotiationNeeded();
        return reuse.sender;
      }
      const t = this._addTransceiverInternal(track.kind, { direction: 'sendrecv', streamIds, fromAddTrack: true, track });
      this._updateNegotiationNeeded();
      return t.sender;
    }
    removeTrack(sender) {
      this._check();
      const t = this.getTransceivers().find((x) => x.sender === sender);
      if (!t) throw new DOMException('sender does not belong to this connection', 'InvalidAccessError');
      if (!sender.track) return;
      sender._setTrack(null);
      if (t._direction === 'sendrecv') t._direction = 'recvonly';
      else if (t._direction === 'sendonly') t._direction = 'inactive';
      this._syncTx(t); this._updateNegotiationNeeded();
    }
    addTransceiver(trackOrKind, init = {}) {
      this._check();
      const track = typeof trackOrKind === 'string' ? null : trackOrKind;
      const kind = track ? track.kind : trackOrKind;
      if (kind !== 'audio' && kind !== 'video') throw new TypeError(`invalid kind ${kind}`);
      const direction = init.direction || 'sendrecv';
      if (!DIRECTIONS.includes(direction)) throw new TypeError(`invalid direction ${direction}`);
      const streamIds = (init.streams || []).map((s) => s.id);
      const t = this._addTransceiverInternal(kind, { direction, streamIds, fromAddTrack: false, track });
      if (init.sendEncodings && init.sendEncodings.length) t.sender._params.encodings = init.sendEncodings.map((e) => ({ ...e }));
      this._updateNegotiationNeeded();
      return t;
    }

    _stream(id) {
      let s = this._trackStreams.get(id);
      if (!s) {
        s = new MediaStream();
        // matrix-js-sdk keys sdp_stream_metadata on the remote msid stream id.
        Object.defineProperty(s, 'id', { value: id, configurable: true });
        this._trackStreams.set(id, s);
      }
      return s;
    }
    _removeRemoteTrack(t) {
      if (!t._receiving) return;
      t._receiving = false;
      const track = t.receiver.track;
      for (const s of t._recvStreams) {
        if (track) { try { s.removeTrack(track); } catch {} s.dispatchEvent(trackEvent('removetrack', track)); }
      }
      t._recvStreams = [];
    }
    // W3C "process remote tracks" after a remote description is applied.
    _processRemoteTracks() {
      const events = [];
      for (const t of this._txs.values()) {
        if (!t._mid || t._stopping) continue;
        const d = t._remote.dir;
        const sends = d === 'sendrecv' || d === 'sendonly';
        const track = t.receiver.track;
        if (sends && track) {
          const streams = (t._remote.streams.length ? t._remote.streams : []).map((id) => this._stream(id));
          if (!t._receiving) {
            t._receiving = true;
            for (const s of streams) if (!s.getTracks().includes(track)) s.addTrack(track);
            t._recvStreams = streams;
            events.push(new RTCTrackEvent('track', { receiver: t.receiver, track, streams, transceiver: t }));
          } else {
            for (const s of t._recvStreams) if (!streams.includes(s)) { try { s.removeTrack(track); } catch {} s.dispatchEvent(trackEvent('removetrack', track)); }
            const added = streams.filter((s) => !t._recvStreams.includes(s));
            for (const s of added) { s.addTrack(track); s.dispatchEvent(trackEvent('addtrack', track)); }
            t._recvStreams = streams;
            // W3C: a grown set of associated streams fires track again. An SFU
            // may answer before it knows the msid (LiveKit does), and pages
            // ignore a track event without streams.
            if (added.length) events.push(new RTCTrackEvent('track', { receiver: t.receiver, track, streams, transceiver: t }));
          }
        } else if (!sends) {
          this._removeRemoteTrack(t);
        }
      }
      for (const e of events) this.dispatchEvent(e);
    }
    _applyStates(states, { remote, answerApplied }) {
      const seen = new Set();
      for (const st of states) {
        seen.add(st.id);
        let t = this._txs.get(st.id);
        if (!t) {
          t = new RTCRtpTransceiver(this, { id: st.id, kind: st.kind, direction: st.direction, streamIds: [], senderTrackId: st.senderTrackId, fromAddTrack: false, createdByRemote: true });
          this._txs.set(st.id, t);
        }
        const wasSending = t._currentDirection === 'sendrecv' || t._currentDirection === 'sendonly';
        t._mid = st.mid;
        if (st.currentDirection === 'stopped') { t._stopped = true; t._stopping = true; }
        else t._currentDirection = st.currentDirection;
        t._remote = { dir: st.remoteDirection, streams: st.remoteStreamIds || [], track: st.remoteTrackId };
        if (answerApplied && t._mid) t._negotiatedDirection = t._direction;
        const sending = t._currentDirection === 'sendrecv' || t._currentDirection === 'sendonly';
        if (sending && !wasSending && t.sender._pipe) t.sender._pipe.forceKey = true;
      }
      for (const [id, t] of this._txs) {
        if (!seen.has(id) && t._createdByRemote) { this._removeRemoteTrack(t); t.receiver._pipe.stop(); this._txs.delete(id); }
      }
      if (remote) this._processRemoteTracks();
    }

    createOffer(options) {
      if (typeof options === 'function') return Promise.reject(new TypeError('legacy callback API is not supported'));
      const create = async () => {
        const id = await this._id;
        if (options && options.iceRestart) await invoke('pc_restart_ice', { id });
        return new RTCSessionDescription(await invoke('pc_create_offer', { id }));
      };
      if (this.signalingState !== 'stable') return this._enqueue(create);
      // Asked for while stable, but queued behind a setLocalDescription(offer): the
      // engine would hand that same offer back, and it is spent once answered. Wait
      // for the answer, then build the offer the caller expects.
      const attempt = () => this._enqueue(async () => (this.signalingState === 'have-local-offer' ? null : create()))
        .then((offer) => offer || this._untilStable().then(attempt));
      return attempt();
    }
    _untilStable() {
      if (this._closed || this.signalingState === 'stable') return Promise.resolve();
      return new Promise((resolve) => { (this._stableWaiters ||= []).push(resolve); });
    }
    _releaseStableWaiters() {
      const waiters = this._stableWaiters || [];
      this._stableWaiters = null;
      for (const resolve of waiters) resolve();
    }
    createAnswer(options) {
      if (typeof options === 'function') return Promise.reject(new TypeError('legacy callback API is not supported'));
      return this._enqueue(async () => {
        if (this.signalingState !== 'have-remote-offer' && this.signalingState !== 'have-local-pranswer') {
          throw new DOMException('createAnswer needs a remote offer', 'InvalidStateError');
        }
        return new RTCSessionDescription(await invoke('pc_create_answer', { id: await this._id }));
      });
    }

    setLocalDescription(desc) {
      return this._enqueue(async () => {
        const id = await this._id;
        let d = desc && desc.sdp ? { type: desc.type, sdp: desc.sdp } : null;
        if (desc && desc.type === 'rollback') d = { type: 'rollback', sdp: '' };
        if (!d) {
          const type = desc && desc.type ? desc.type
            : (this.signalingState === 'have-remote-offer' || this.signalingState === 'have-local-pranswer') ? 'answer' : 'offer';
          const made = await invoke(type === 'offer' ? 'pc_create_offer' : 'pc_create_answer', { id });
          d = { type, sdp: made.sdp };
        }
        const states = await invoke('pc_set_local', { id, desc: d });
        if (d.type === 'rollback') {
          const wasRemote = this.signalingState === 'have-remote-offer';
          if (wasRemote) this._remote = this._currentRemote; else this._local = this._currentLocal;
          this._applyStates(states, { remote: wasRemote, answerApplied: false });
          this._setSignaling('stable');
          return;
        }
        if (d.type === 'offer') { this._negotiationNeeded = false; this._nnFired = false; }
        if (/\r?\nm=application /.test('\n' + d.sdp)) this._pendingDataNegotiation = false;
        this._local = new RTCSessionDescription(d);
        this._applyStates(states, { remote: false, answerApplied: d.type === 'answer' });
        if (d.type === 'answer') {
          this._currentLocal = this._local; this._currentRemote = this._remote;
          this._setSignaling('stable');
        } else if (d.type === 'offer') this._setSignaling('have-local-offer');
        else this._setSignaling('have-local-pranswer');
      });
    }

    setRemoteDescription(desc) {
      return this._enqueue(async () => {
        if (!desc || !desc.type) throw new TypeError('description needs a type');
        const d = { type: desc.type, sdp: desc.sdp || '' };
        const id = await this._id;
        if (d.type === 'offer' && this.signalingState === 'have-local-offer') {
          // Implicit rollback (perfect negotiation, polite side).
          this._local = this._currentLocal;
        }
        const states = await invoke('pc_set_remote', { id, desc: d });
        if (d.type === 'rollback') {
          this._remote = this._currentRemote;
          this._applyStates(states, { remote: true, answerApplied: false });
          this._setSignaling('stable');
          return;
        }
        this._remote = new RTCSessionDescription(d);
        if (this.canTrickleIceCandidates === null) this.canTrickleIceCandidates = /a=ice-options:[^\r\n]*trickle/.test(d.sdp);
        if (d.type === 'answer') {
          this._currentLocal = this._local; this._currentRemote = this._remote;
          this._applyStates(states, { remote: true, answerApplied: true });
          this._setSignaling('stable');
        } else if (d.type === 'offer') {
          if (this.signalingState === 'have-local-offer') this.signalingState = 'stable'; // rolled back
          this._applyStates(states, { remote: true, answerApplied: false });
          this._setSignaling('have-remote-offer');
        } else this._setSignaling('have-remote-pranswer');
      });
    }

    addIceCandidate(candidate) {
      return this._enqueue(async () => {
        if (!this._remote) throw new DOMException('addIceCandidate needs a remote description', 'InvalidStateError');
        if (!candidate || !candidate.candidate) return; // end-of-candidates
        const c = candidate instanceof RTCIceCandidate ? candidate.toJSON() : candidate;
        if (c.sdpMid == null && c.sdpMLineIndex == null) throw new TypeError('candidate needs sdpMid or sdpMLineIndex');
        await invoke('pc_add_ice', { id: await this._id, candidate: { candidate: c.candidate, sdpMid: c.sdpMid ?? null, sdpMLineIndex: c.sdpMLineIndex ?? null } });
      });
    }

    restartIce() {
      if (this._closed) return;
      this._id.then((id) => invoke('pc_restart_ice', { id })).catch(() => {});
      this._restartPending = true;
      // A restart needs an offer even if nothing else changed.
      this._negotiationNeeded = false; this._nnFired = false;
      setTimeout(() => { if (!this._closed && this.signalingState === 'stable') { this._nnFired = true; this.dispatchEvent(new Event('negotiationneeded')); } }, 0);
    }

    createDataChannel(label, init = {}) {
      this._check();
      if (init.maxPacketLifeTime != null && init.maxRetransmits != null) {
        throw new TypeError('maxPacketLifeTime and maxRetransmits are mutually exclusive');
      }
      if (init.negotiated && init.id == null) throw new TypeError('negotiated channels need an id');
      const opts = {
        ordered: init.ordered ?? true,
        maxPacketLifeTime: init.maxPacketLifeTime ?? null,
        maxRetransmits: init.maxRetransmits ?? null,
        protocol: init.protocol ?? '',
        negotiated: !!init.negotiated,
        id: init.id ?? null,
      };
      let resolveHandle, rejectHandle;
      const handle = new Promise((res, rej) => { resolveHandle = res; rejectHandle = rej; });
      handle.catch(() => {});
      const dc = new RTCDataChannel(this, label, opts, handle);
      if (!opts.negotiated && !this._hasSctp()) { this._pendingDataNegotiation = true; this._updateNegotiationNeeded(); }
      // In the operations chain so a following createOffer includes it.
      this._enqueue(async () => {
        const info = await invoke('dc_create', { id: await this._id, label: String(label), init: opts });
        dc._handle = info.handle;
        if (info.id != null) dc.id = info.id;
        this._register(info.handle, dc);
        resolveHandle(info.handle);
      }).catch((e) => { rejectHandle(e); dc._onClose(); });
      return dc;
    }

    _register(handle, dc) {
      this._channels.set(handle, dc);
      const early = this._orphans.get(handle);
      if (early) { this._orphans.delete(handle); early.forEach((m) => this._onEngine(m)); }
    }

    _dc(handle, m) {
      const dc = this._channels.get(handle);
      if (!dc) {
        if (!this._orphans.has(handle)) this._orphans.set(handle, []);
        this._orphans.get(handle).push(m);
      }
      return dc;
    }

    _onEngine(m) {
      if (this._closed) return;
      if (isArrayBuffer(m) || ArrayBuffer.isView(m) || Array.isArray(m)) {
        const bytes = isArrayBuffer(m) ? new Uint8Array(m) : Array.isArray(m) ? Uint8Array.from(m) : new Uint8Array(m.buffer, m.byteOffset, m.byteLength);
        const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
        const handle = dv.getUint32(0, true);
        const kind = bytes[4];
        if (kind === 3) { // decoded audio for a receiver
          const t = this._txs.get(handle);
          if (t && !t._stopping && t.receiver._pipe.pcm) t.receiver._pipe.pcm(bytes.subarray(16));
          return;
        }
        if (kind === 2) { // media frame
          const t = this._txs.get(handle);
          if (t && !t._stopping && bytes[7] === 1) { // our own Opus, for the sender's transform
            t.sender._out({ data: bytes.slice(16), key: true, ts: Number(dv.getBigUint64(8, true)), codec: bytes[6], video: false });
            return;
          }
          if (t && !t._stopping) t.receiver._pipe.frame(bytes[6], (bytes[5] & 1) === 1, Number(dv.getBigUint64(8, true)), bytes.subarray(16));
          return;
        }
        const dc = this._dc(handle, m);
        if (dc) dc._onMessage(kind, bytes.subarray(5));
        return;
      }
      switch (m.type) {
        case 'icecandidate':
          this.dispatchEvent(new RTCPeerConnectionIceEvent('icecandidate', { candidate: m.candidate ? new RTCIceCandidate(m.candidate) : null }));
          break;
        case 'icegatheringstatechange':
          if (this.iceGatheringState !== m.state) { this.iceGatheringState = m.state; this.dispatchEvent(new Event('icegatheringstatechange')); }
          break;
        case 'iceconnectionstatechange':
          if (this.iceConnectionState !== m.state) { this.iceConnectionState = m.state; this.dispatchEvent(new Event('iceconnectionstatechange')); }
          break;
        case 'connectionstatechange':
          if (this.connectionState !== m.state) { this.connectionState = m.state; this.dispatchEvent(new Event('connectionstatechange')); }
          break;
        case 'signalingstatechange':
          break; // tracked in JS so it is correct when each promise resolves
        case 'negotiationneeded':
          this._updateNegotiationNeeded();
          break;
        case 'keyframerequest': {
          const t = this._txs.get(m.tx);
          if (t && t.sender._pipe) t.sender._pipe.forceKey = true;
          break;
        }
        case 'targetbitrate': {
          // Split what remains after audio across active video senders.
          const video = [...this._txs.values()].filter((t) => t.kind === 'video' && t.sender._pipe && t.sender.track && t.sender._pipe.setBitrate);
          const audio = [...this._txs.values()].filter((t) => t.kind === 'audio' && t.sender.track).length;
          const share = Math.max(0, m.bps - audio * 40_000) / Math.max(1, video.length);
          for (const t of video) t.sender._pipe.setBitrate(share);
          this._targetBitrate = m.bps;
          break;
        }
        case 'datachannel': {
          const c = m.channel;
          const dc = new RTCDataChannel(this, c.label, {
            ordered: c.ordered, maxPacketLifeTime: c.maxPacketLifeTime, maxRetransmits: c.maxRetransmits,
            protocol: c.protocol, negotiated: c.negotiated, id: c.id,
          }, c.handle);
          this._register(c.handle, dc);
          this.dispatchEvent(new RTCDataChannelEvent('datachannel', { channel: dc }));
          break;
        }
        case 'dc.open': { const dc = this._dc(m.handle, m); if (dc) dc._onOpen(m.id); break; }
        case 'dc.close': { const dc = this._dc(m.handle, m); if (dc) dc._onClose(); break; }
        case 'dc.error': {
          const dc = this._dc(m.handle, m);
          if (dc) dc.dispatchEvent(Object.assign(new Event('error'), { error: new DOMException(m.message, 'OperationError') }));
          break;
        }
        case 'dc.bufferedamountlow': { const dc = this._dc(m.handle, m); if (dc) dc._refreshBuffered(); break; }
      }
    }

    // Um sender ou receiver só enxerga o próprio fluxo, como nos navegadores.
    async _statsFor(tx, type) {
      const report = await this.getStats();
      for (const [k, v] of [...report]) {
        if (/^(in|out)bound-rtp$/.test(v.type) && (v.type !== type || v.mid !== tx._mid)) report.delete(k);
      }
      return report;
    }
    async getStats(selector) {
      await Promise.all([...this._txs.values()].map((t) => t.sender._pipe && t.sender._pipe.refreshStats && t.sender._pipe.refreshStats()));
      const raw = await invoke('pc_get_stats', { id: await this._id });
      const report = new Map();
      const ts = performance.timeOrigin + performance.now();
      for (const [key, entry] of Object.entries(raw)) {
        const s = { timestamp: ts };
        for (const [k, v] of Object.entries(entry)) s[camel(k)] = v;
        s.id = s.id || key;
        report.set(s.id, s);
      }
      for (const t of this._txs.values()) {
        if (!t._mid) continue;
        if (t.receiver._pipe) report.set(`IN${t._id}`, { id: `IN${t._id}`, type: 'inbound-rtp', kind: t.kind, mid: t._mid, timestamp: ts, trackIdentifier: t.receiver.track && t.receiver.track.id, ...t.receiver._pipe.stats() });
        if (t.sender._pipe) report.set(`OUT${t._id}`, { id: `OUT${t._id}`, type: 'outbound-rtp', kind: t.kind, mid: t._mid, timestamp: ts, ...t.sender._pipe.stats(), ...(t.sender._encPusher ? { transformedSent: t.sender._encPusher.sent, transformedDropped: t.sender._encPusher.dropped } : {}) });
      }
      for (const v of [...report.values()]) {
        if (!v.mimeType || !/bound-rtp$/.test(v.type)) continue;
        const neg = v.kind === 'video' ? negotiatedVideo(this, v.mid) : null;
        v.codecId = `C${v.id}`;
        report.set(v.codecId, { id: v.codecId, type: 'codec', timestamp: ts, mimeType: v.mimeType, sdpFmtpLine: v.sdpFmtpLine || (neg && neg.fmtp) || '' });
      }
      if (selector) for (const [k, v] of [...report]) if (v.kind && v.kind !== selector.kind) report.delete(k);
      return report;
    }

    close() {
      if (this._closed) return;
      this._closed = true; livePeers.delete(this); restAudio();
      this.signalingState = 'closed';
      this.iceConnectionState = 'closed';
      this.connectionState = 'closed';
      for (const dc of this._channels.values()) dc.readyState = 'closed';
      for (const t of this._txs.values()) {
        t._stopping = true; t._stopped = true;
        if (t.sender._pipe) t.sender._pipe.stop();
        t.receiver._pipe.stop();
      }
      this._id.then((id) => invoke('pc_close', { id })).catch(() => {});
      this._releaseStableWaiters();
    }

    static generateCertificate() {
      return Promise.reject(new DOMException('generateCertificate is not supported', 'NotSupportedError'));
    }
  }
  defineHandlers(RTCPeerConnection.prototype, [
    'icecandidate', 'icecandidateerror', 'icegatheringstatechange', 'iceconnectionstatechange',
    'connectionstatechange', 'signalingstatechange', 'negotiationneeded', 'datachannel', 'track',
  ]);

  const expose = {
    RTCPeerConnection, RTCSessionDescription, RTCIceCandidate, RTCDataChannel,
    RTCPeerConnectionIceEvent, RTCDataChannelEvent, RTCTrackEvent,
    RTCRtpSender, RTCRtpReceiver, RTCRtpTransceiver, RTCDTMFSender, RTCDTMFToneChangeEvent, RTCRtpScriptTransform,
  };
  if (TauriWorker) expose.Worker = TauriWorker;
  for (const [name, value] of Object.entries(expose)) {
    Object.defineProperty(window, name, { value, writable: true, configurable: true, enumerable: false });
  }
  Object.defineProperty(window, 'webkitRTCPeerConnection', { value: RTCPeerConnection, writable: true, configurable: true });
  // Marker on the constructor and its prototype (wrappers such as webrtc-adapter
  // replace the constructor but keep the prototype).
  const marker = { level: 'L3', engine: info.engine };
  Object.defineProperty(RTCPeerConnection, '__tauriShim', { value: marker });
  Object.defineProperty(RTCPeerConnection.prototype, '__tauriShim', { value: marker });
})();

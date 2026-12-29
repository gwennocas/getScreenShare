// getScreenShare: entra na sala do LiveKit, publica a tela e mostra as telas dos outros.
// "LivekitClient" vem do livekit-client.umd.js carregado no index.html.
const { Room, RoomEvent, Track } = LivekitClient;

const $ = (id) => document.getElementById(id);
const SVG_NS = 'http://www.w3.org/2000/svg';
const ROOM_RE = /^[\p{L}\p{N}_\- ]{1,64}$/u;
const AVATAR_TINTS = 5; // cores em style.css, uma lista por estilo

const els = {
  lobby: $('lobby'), roomView: $('room-view'), roomChip:$('room-chip'),
  roomName: $('room-name'), copyRoom:$('btn-copy-room'),
  conn: $('conn'), connText:$('conn-text'),
  form: $('join-form'), name: $('name'), room:$('room'), lobbyError: $('lobby-error'), join:$('btn-join'),
  recentRooms: $('recent-rooms'), recentRoomList: $('recent-room-list'),
  chatForm: $('chat-form'), chatInput: $('chat-input'), chatSend: $('chat-send'), chatMessages: $('chat-messages'),
  peopleList: $('people-list'), peopleCount:$('people-count'),
  own: $('own'), ownStats:$('own-stats'), ownSource:$('own-source'),
  grid: $('grid'), empty:$('empty'), emptyTitle: $('empty-title'), emptyText:$('empty-text'),
  share: $('btn-share'), switch: $('btn-switch'), stop: $('btn-stop'), preview: $('btn-preview'), leave:$('btn-leave'),
  camera: $('btn-camera'), cameraStop: $('btn-camera-stop'),
  cameraPicker: $('camera-picker'), cameraDevice: $('camera-device'), cameraHint: $('camera-hint'),
  cameraDetect: $('camera-detect'),
  cameraPickerStart: $('camera-picker-start'), cameraPickerCancel: $('camera-picker-cancel'),
  cameraPickerClose: $('camera-picker-close'),
  audioSink: $('audio-sink'), toasts: $('toasts'), settingsBtn:$('btn-settings'),
  picker: $('picker'), pickerGrid: $('picker-grid'), pickerHint:$('picker-hint'),
  pickerTitle: $('picker-title'), pickerDescription: $('picker-description'),
  pickerStart: $('picker-start'), pickerCancel: $('picker-cancel'), pickerClose:$('picker-close'),
  pickerRefresh: $('picker-refresh'), tabScreen: $('tab-screen'), tabWindow:$('tab-window'),
  pkQuality: $('pk-quality'), pkHint: $('pk-hint'), pkAudio:$('pk-audio'),
  settings: $('settings'),
  stServerUrl: $('st-server-url'), stAccessCode:$('st-access-code'),
  stCheck: $('st-check'), stCheckResult:$('st-check-result'),
  stCodec: $('st-codec'), stSimulcast:$('st-simulcast'), stSimulcastOption: $('st-simulcast-option'), stStats: $('st-stats'), stLowLatency:$('st-lowlatency'),
  stGpu: $('st-gpu'), stGpuStatus:$('st-gpu-status'), appVersion:$('app-version'),
  settingsTabGeneral: $('settings-tab-general'), settingsTabLook: $('settings-tab-look'), settingsTabUpdates: $('settings-tab-updates'),
  settingsPaneGeneral: $('settings-pane-general'), settingsPaneUpdates: $('settings-pane-updates'),
  settingsPaneLook: $('settings-pane-look'), stThemes: $('st-themes'),
  stUpdateVersion: $('st-update-version'), stUpdateCheck: $('st-update-check'),
  stUpdateAction: $('st-update-action'), stUpdateStatus: $('st-update-status'),
  settingsClose: $('settings-close'), settingsDone:$('settings-done'),
};

let localServer = null; // veja local-server.js
let room = null;
let leaving = false;
let focusedId = null;
let stopOwnStats = null;
let localShareTrack = null;
let showOwnPreview = false;
let shareBusy = false;
let shareStopping = false;
let shareGeneration = 0;
let shareOptions = null;
let activeSourceId = null;
let pickerMode = 'start';
let sourcesGeneration = 0;
let localCameraTrack = null;
let cameraBusy = false;
let pickedSourceId = null;
let pickerKind = 'screen';
let pickerSources = [];
let appPlatform = 'unknown';
let usesWaylandPortal = false;
let usesSystemPicker = false;
let supportsScreenAudio = false;
let screenAudioContext = null;
let screenAudioNode = null;
let excludedAudioTrack = null;
let screenAudioErrorUnsubscribe = null;

const tiles = new Map();       // identity:source -> { el, video, track, stop }
const audioByPeer = new Map(); // identity -> { els: [], volume, muted }
const RECENT_ROOMS_KEY = 'getscreenshare.recent-rooms.v1';
const CHAT_TOPIC = 'getscreenshare-chat-v1';

// ---------- Utilidades ----------

function icon(id) {
  const svg = document.createElementNS(SVG_NS, 'svg');
  svg.setAttribute('class', 'i');
  const use = document.createElementNS(SVG_NS, 'use');
  use.setAttribute('href', `#${id}`);
  svg.appendChild(use);
  return svg;
}

function iconButton(iconId, label, className) {
  const b = document.createElement('button');
  b.type = 'button';
  b.className = `tile-btn ${className || ''}`.trim();
  b.setAttribute('aria-label', label);
  b.title = label;
  b.appendChild(icon(iconId));
  return b;
}

function toast(message, { kind = 'info', sticky = false } = {}) {
  const t = document.createElement('div');
  t.className = `toast ${kind}`;
  t.textContent = message;
  els.toasts.appendChild(t);
  const dismiss = () => t.remove();
  if (!sticky) setTimeout(dismiss, kind === 'error' ? 7000 : 4000);
  return { dismiss };
}

function friendlyError(err) {
  const msg = (err && err.message) || String(err);
  return msg.replace(/^Error invoking remote method '[^']+': (Error: )?/, '');
}

function cleanName(v) {
  return String(v || '').replace(/\s+/g, ' ').trim().slice(0, 40);
}

function cleanRoom(v) {
  const r = String(v || '').replace(/\s+/g, ' ').trim();
  return ROOM_RE.test(r) ? r : '';
}

function displayName(p) {
  return p.name || p.identity;
}

function tileId(participant, source) {
  return `${participant.identity}:${source}`;
}

function hashIndex(str, mod) {
  let h = 0;
  for (let i = 0; i < str.length; i++) h = (h * 31 + str.charCodeAt(i)) >>> 0;
  return h % mod;
}

function renderKv(dl, rows) {
  const frag = document.createDocumentFragment();
  rows.forEach(([k, v]) => {
    const dt = document.createElement('dt');
    dt.textContent = k;
    const dd = document.createElement('dd');
    dd.textContent = v;
    dd.title = v;
    if (k === 'Codificação' || k === 'Decodificador') {
      dd.dataset.tone = v === 'placa de vídeo' ? 'good' : v === 'processador' ? 'warn' : '';
    }
    frag.append(dt, dd);
  });
  dl.replaceChildren(frag);
}

// Linha curta de estatísticas (em cima da tela): cada item é um pedaço separado.
function renderBrief(container, segments) {
  const frag = document.createDocumentFragment();
  (segments || []).forEach((text) => {
    const s = document.createElement('span');
    s.textContent = text;
    frag.appendChild(s);
  });
  container.replaceChildren(frag);
}

function setView(view) {
  document.body.dataset.view = view;
  els.lobby.hidden = view !== 'lobby';
  els.roomView.hidden = view !== 'room';
  els.roomChip.hidden = view !== 'room';
}

function showLobbyError(text) {
  els.lobbyError.textContent = text || '';
  els.lobbyError.hidden = !text;
}

const QUALITY_LABEL = {
  excellent: 'Conexão ótima',
  good: 'Conexão boa',
  poor: 'Conexão ruim',
  lost: 'Sem conexão',
  unknown: 'Medindo conexão',
};

function setConnQuality(q) {
  const key = QUALITY_LABEL[q] ? q : 'unknown';
  els.conn.dataset.q = key;
  els.connText.textContent = QUALITY_LABEL[key];
}

// ---------- Entrar e sair ----------

async function joinRoom(event) {
  event.preventDefault();
  showLobbyError('');

  const name = cleanName(els.name.value) || 'Convidado';
  const roomName = cleanRoom(els.room.value);
  if (!roomName) {
    showLobbyError('Escreva o nome da sala usando letras, números, espaço, - ou _ (até 64 caracteres).');
    els.room.focus();
    return;
  }

  els.join.disabled = true;
  els.join.textContent = 'Conectando';

  try {
    const identity = `${name.replace(/[^\p{L}\p{N}_-]/gu, '').slice(0, 24) || 'user'}-${Math.random().toString(36).slice(2, 7)}`;
    const { token, url } = await window.api.getToken({
      ...await localServer.address(),
      room: roomName,
      identity,
      name,
    });

    const r = new Room({
      adaptiveStream: true, // só baixa a resolução que o quadro realmente mostra
      dynacast: true,       // quem transmite para de enviar camadas que ninguém está vendo
    });
    installH264ProfilePreference(r, getSettings);
    bindRoomEvents(r);
    // Sem TLS o servidor está na rede local ou na VPN: dispensa perguntar o
    // próprio endereço a um serviço de fora.
    await r.connect(url, token, url.startsWith('ws:') ? { rtcConfig: { iceServers: [] } } : {});
    try { await r.startAudio(); } catch (_) { /* sem problema */ }

    room = r;
    saveSettings({ name: els.name.value.trim(), room: roomName });
    rememberRoom(roomName);
    els.chatMessages.replaceChildren();
    els.roomName.textContent = roomName;
    setConnQuality('unknown');
    setView('room');
    renderPeople();
    updateGrid();
  } catch (err) {
    console.error(err);
    showLobbyError(friendlyError(err));
  } finally {
    els.join.disabled = false;
    els.join.textContent = 'Entrar na sala';
  }
}

async function leaveRoom() {
  if (!room) return;
  leaving = true;
  shareGeneration++;
  if (els.picker.open) els.picker.close();
  await stopCamera();
  await stopScreenAudioTrack();
  try { await room.disconnect(); } catch (_) { /* ignora */ }
  // o evento Disconnected faz a limpeza
}

function cleanupRoom() {
  void stopScreenAudioTrack();
  if (stopOwnStats) { stopOwnStats(); stopOwnStats = null; }
  localShareTrack = null;
  shareGeneration++;
  shareOptions = null;
  activeSourceId = null;
  if (els.picker.open) els.picker.close();
  if (localCameraTrack) localCameraTrack.stop();
  localCameraTrack = null;
  cameraBusy = false;
  els.camera.disabled = false;
  els.camera.hidden = false;
  els.cameraStop.hidden = true;
  if (els.cameraPicker.open) els.cameraPicker.close();
  [...tiles.keys()].forEach(removeTile);
  audioByPeer.forEach((a) => a.els.forEach((e) => e.remove()));
  audioByPeer.clear();
  focusedId = null;
  room = null;
  showOwnPreview = false;
  els.preview.hidden = true;
  els.preview.textContent = 'Mostrar minha tela';
  els.preview.setAttribute('aria-pressed', 'false');
  els.own.hidden = true;
  els.share.hidden = false;
  els.switch.hidden = true;
  els.stop.hidden = true;
  els.peopleList.replaceChildren();
  updateGrid();
}

function bindRoomEvents(r) {
  let reconnectToast = null;
  r.on(RoomEvent.TrackSubscribed, onTrackSubscribed)
    .on(RoomEvent.TrackUnsubscribed, onTrackUnsubscribed)
    .on(RoomEvent.DataReceived, onRoomData)
    .on(RoomEvent.ParticipantConnected, (p) => { toast(`${displayName(p)} entrou`); renderPeople(); })
    .on(RoomEvent.ParticipantDisconnected, (p) => {
      toast(`${displayName(p)} saiu`);
      removeTile(tileId(p, Track.Source.ScreenShare));
      removeTile(tileId(p, Track.Source.Camera));
      renderPeople();
    })
    .on(RoomEvent.TrackPublished, renderPeople)
    .on(RoomEvent.TrackUnpublished, renderPeople)
    .on(RoomEvent.LocalTrackPublished, renderPeople)
    .on(RoomEvent.LocalTrackUnpublished, (pub) => {
      // Ao refazer a conexão, o LiveKit retira tudo e publica de novo: não é o
      // fim. O que não voltar é encerrado em Reconnected.
      if (r.state === 'reconnecting') return;
      if (pub.source === Track.Source.ScreenShare) onShareEnded();
      if (pub.source === Track.Source.Camera) onCameraEnded();
      renderPeople();
    })
    .on(RoomEvent.ConnectionQualityChanged, (q, p) => { if (p && p.isLocal) setConnQuality(q); })
    .on(RoomEvent.Reconnecting, () => {
      reconnectToast = toast('Conexão perdida. Tentando reconectar', { kind: 'warn', sticky: true });
      setConnQuality('lost');
    })
    .on(RoomEvent.Reconnected, () => {
      if (reconnectToast) reconnectToast.dismiss();
      toast('Reconectado', { kind: 'ok' });
      setConnQuality('unknown');
      const published = (track, source) => r.localParticipant.getTrackPublication(source)?.track === track;
      if (localShareTrack && !published(localShareTrack, Track.Source.ScreenShare)) onShareEnded();
      if (localCameraTrack && !published(localCameraTrack, Track.Source.Camera)) onCameraEnded();
      // A câmera pode ter sido reaberta no caminho.
      if (localCameraTrack) watchCamera(localCameraTrack);
      renderPeople();
    })
    .on(RoomEvent.Disconnected, () => {
      if (reconnectToast) reconnectToast.dismiss();
      const wasLeaving = leaving;
      leaving = false;
      cleanupRoom();
      setView('lobby');
      if (!wasLeaving) toast('Você foi desconectado da sala', { kind: 'error' });
    });
}

function onRoomData(payload, participant, _kind, topic) {
  if (topic !== CHAT_TOPIC) return;
  try {
    const message = JSON.parse(new TextDecoder().decode(payload));
    if (message.type !== 'chat' || typeof message.text !== 'string') return;
    const text = message.text.trim().slice(0, 400);
    if (text) appendChatMessage(participant ? displayName(participant) : 'Convidado', text, Date.now());
  } catch (_) { /* ignora dados que não são mensagens válidas */ }
}

async function sendChatMessage(event) {
  event.preventDefault();
  const text = els.chatInput.value.trim().slice(0, 400);
  if (!room || !text || els.chatSend.disabled) return;
  const activeRoom = room;
  els.chatSend.disabled = true;
  try {
    await activeRoom.localParticipant.publishData(
      new TextEncoder().encode(JSON.stringify({ type: 'chat', text })),
      { reliable: true, topic: CHAT_TOPIC },
    );
    if (room === activeRoom) {
      appendChatMessage(displayName(activeRoom.localParticipant), text, Date.now());
      els.chatInput.value = '';
    }
  } catch (err) {
    toast(`Não foi possível enviar: ${friendlyError(err)}`, { kind: 'error' });
  } finally {
    els.chatSend.disabled = false;
  }
}

function appendChatMessage(name, text, timestamp) {
  const li = document.createElement('li');
  const head = document.createElement('div');
  head.className = 'chat-message-head';
  const author = document.createElement('strong');
  author.textContent = name;
  const time = document.createElement('time');
  time.dateTime = new Date(timestamp).toISOString();
  time.textContent = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' }).format(timestamp);
  const body = document.createElement('p');
  body.textContent = text;
  head.append(author, time);
  li.append(head, body);
  els.chatMessages.appendChild(li);
  while (els.chatMessages.children.length > 200) els.chatMessages.firstElementChild.remove();
  els.chatMessages.scrollTop = els.chatMessages.scrollHeight;
}

function readRecentRooms() {
  try {
    const value = JSON.parse(localStorage.getItem(RECENT_ROOMS_KEY) || '[]');
    return Array.isArray(value) ? value.filter((item) => item && typeof item.name === 'string' && cleanRoom(item.name)) : [];
  } catch (_) { return []; }
}

function rememberRoom(name) {
  const rooms = [{ name, visitedAt: Date.now() }, ...readRecentRooms().filter((item) => item.name !== name)].slice(0, 8);
  try { localStorage.setItem(RECENT_ROOMS_KEY, JSON.stringify(rooms)); } catch (_) { /* histórico opcional */ }
  renderRecentRooms(rooms);
}

function renderRecentRooms(rooms = readRecentRooms()) {
  if (!rooms.length) {
    els.recentRooms.hidden = true;
    return;
  }
  const frag = document.createDocumentFragment();
  rooms.forEach(({ name, visitedAt }) => {
    const li = document.createElement('li');
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'recent-room';
    const roomName = document.createElement('span');
    roomName.textContent = name;
    const date = document.createElement('time');
    if (Number.isFinite(visitedAt) && Math.abs(visitedAt) <= 8.64e15) {
      date.dateTime = new Date(visitedAt).toISOString();
      date.textContent = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' }).format(visitedAt);
    } else date.textContent = 'recente';
    button.append(roomName, date);
    button.addEventListener('click', () => {
      els.room.value = name;
      els.form.requestSubmit();
    });
    li.appendChild(button);
    frag.appendChild(li);
  });
  els.recentRoomList.replaceChildren(frag);
  els.recentRooms.hidden = false;
}

// ---------- Pessoas ----------

function isSharing(p) {
  return !!p.getTrackPublication(Track.Source.ScreenShare);
}

function hasCamera(p) {
  const pub = p.getTrackPublication(Track.Source.Camera);
  return !!pub && !pub.isMuted;
}

function renderPeople() {
  if (!room) return;
  const remotes = [...room.remoteParticipants.values()]
    .sort((a, b) => displayName(a).localeCompare(displayName(b)));
  const all = [room.localParticipant, ...remotes];
  els.peopleCount.textContent = String(all.length);

  const frag = document.createDocumentFragment();
  all.forEach((p) => {
    const li = document.createElement('li');
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'person';

    const av = document.createElement('span');
    av.className = 'avatar';
    av.dataset.tint = hashIndex(p.identity, AVATAR_TINTS);
    av.textContent = (displayName(p).trim()[0] || '?').toUpperCase();

    const nm = document.createElement('span');
    nm.className = 'person-name';
    nm.textContent = displayName(p);

    btn.append(av, nm);
    if (p.isLocal) {
      const me = document.createElement('span');
      me.className = 'person-tag';
      me.textContent = 'você';
      btn.append(me);
    }
    if (isSharing(p)) {
      const live = document.createElement('span');
      live.className = 'live-badge small';
      live.append(document.createElement('i'), document.createTextNode('ao vivo'));
      btn.append(live);
    }

    if (hasCamera(p)) {
      const camera = document.createElement('span');
      camera.className = 'person-tag';
      camera.textContent = 'câmera';
      btn.append(camera);
    }

    const screenId = tileId(p, Track.Source.ScreenShare);
    const cameraId = tileId(p, Track.Source.Camera);
    const watchId = tiles.has(screenId) ? screenId : cameraId;
    const canWatch = tiles.has(watchId);
    btn.disabled = !canWatch;
    if (canWatch) {
      btn.title = 'Dar foco neste vídeo';
      btn.addEventListener('click', () => toggleFocus(watchId));
    }
    li.appendChild(btn);
    frag.appendChild(li);
  });
  els.peopleList.replaceChildren(frag);
}

// ---------- Telas recebidas ----------

function onTrackSubscribed(track, publication, participant) {
  if ((publication.source === Track.Source.ScreenShare || publication.source === Track.Source.Camera)
      && track.kind === Track.Kind.Video) {
    addTile(participant, track, publication.source);
  } else if (publication.source === Track.Source.ScreenShareAudio && track.kind === Track.Kind.Audio) {
    addAudio(participant, track);
  }
}

function onTrackUnsubscribed(track, publication, participant) {
  if ((publication.source === Track.Source.ScreenShare || publication.source === Track.Source.Camera)
      && track.kind === Track.Kind.Video) {
    removeTile(tileId(participant, publication.source));
  } else if (publication.source === Track.Source.ScreenShareAudio) {
    track.detach().forEach((e) => e.remove());
    audioByPeer.delete(participant.identity);
    const t = tiles.get(tileId(participant, Track.Source.ScreenShare));
    if (t) t.el.classList.remove('has-audio');
  }
}

function addAudio(participant, track) {
  const id = participant.identity;
  const state = audioByPeer.get(id) || { els: [], volume: 1, muted: false };
  const el = track.attach();
  el.volume = state.volume;
  el.muted = state.muted;
  els.audioSink.appendChild(el);
  state.els.push(el);
  audioByPeer.set(id, state);
  const t = tiles.get(tileId(participant, Track.Source.ScreenShare));
  if (t) t.el.classList.add('has-audio');
}

function addTile(participant, track, source) {
  const id = tileId(participant, source);
  const isCamera = source === Track.Source.Camera;
  removeTile(id);
  const s = getSettings();

  const el = document.createElement('div');
  el.className = 'tile';
  el.dataset.id = id;
  el.dataset.stats = s.showStats ? 'on' : 'off';
  el.tabIndex = 0;
  el.setAttribute('role', 'group');
  el.setAttribute('aria-label', `${isCamera ? 'Câmera' : 'Tela'} de ${displayName(participant)}`);

  const video = track.attach();
  video.autoplay = true;
  video.playsInline = true;
  video.muted = true; // o áudio vem de um elemento separado

  const top = document.createElement('div');
  top.className = 'tile-top';
  const nm = document.createElement('span');
  nm.className = 'tile-name';
  nm.textContent = `${displayName(participant)} · ${isCamera ? 'câmera' : 'tela'}`;

  const ctl = document.createElement('div');
  ctl.className = 'tile-ctl';

  // Cada clique troca: resumo, detalhes completos, escondido
  const bStats = iconButton('i-info', 'Estatísticas: resumo, detalhes ou escondido', 'btn-stats');
  bStats.addEventListener('click', (e) => {
    e.stopPropagation();
    const next = { on: 'full', full: 'off', off: 'on' };
    el.dataset.stats = next[el.dataset.stats] || 'on';
  });

  const vol = document.createElement('div');
  vol.className = 'vol';
  const bMute = iconButton('i-volume', 'Silenciar ou ativar o som', 'btn-mute');
  const range = document.createElement('input');
  range.type = 'range';
  range.min = '0';
  range.max = '100';
  range.value = '100';
  range.setAttribute('aria-label', 'Volume');
  const applyVolume = () => {
    const a = audioByPeer.get(participant.identity);
    if (!a) return;
    a.volume = range.value / 100;
    a.els.forEach((e) => { e.volume = a.volume; e.muted = a.muted; });
    bMute.replaceChildren(icon(a.muted || a.volume === 0 ? 'i-volume-off' : 'i-volume'));
  };
  bMute.addEventListener('click', (e) => {
    e.stopPropagation();
    const a = audioByPeer.get(participant.identity);
    if (!a) return;
    a.muted = !a.muted;
    applyVolume();
  });
  range.addEventListener('input', () => {
    const a = audioByPeer.get(participant.identity);
    if (a && a.muted && range.value > 0) a.muted = false;
    applyVolume();
  });
  range.addEventListener('click', (e) => e.stopPropagation());
  vol.append(bMute, range);

  const bFocus = iconButton('i-focus', 'Dar foco nesta tela', 'btn-focus');
  bFocus.addEventListener('click', (e) => { e.stopPropagation(); toggleFocus(id); });

  let zoom = 1;
  const bZoomOut = iconButton('i-minus', 'Diminuir zoom', 'btn-zoom-out');
  const bZoomIn = iconButton('i-plus', 'Aumentar zoom', 'btn-zoom-in');
  const changeZoom = (amount) => {
    zoom = Math.max(1, Math.min(3, zoom + amount));
    video.style.transform = `scale(${zoom})`;
    bZoomOut.disabled = zoom <= 1;
    bZoomIn.disabled = zoom >= 3;
    bZoomReset.disabled = zoom === 1;
  };
  bZoomOut.disabled = true;
  bZoomOut.addEventListener('click', (e) => { e.stopPropagation(); changeZoom(-0.25); });
  bZoomIn.addEventListener('click', (e) => { e.stopPropagation(); changeZoom(0.25); });
  const bZoomReset = iconButton('i-refresh', 'Redefinir zoom', 'btn-zoom-reset');
  bZoomReset.disabled = true;
  bZoomReset.addEventListener('click', (e) => { e.stopPropagation(); zoom = 1; video.style.transform = ''; bZoomOut.disabled = true; bZoomIn.disabled = false; bZoomReset.disabled = true; });

  const bFull = iconButton('i-expand', 'Tela cheia', 'btn-full');
  bFull.addEventListener('click', (e) => { e.stopPropagation(); toggleFullscreen(el); });

  ctl.append(bStats, vol, bZoomOut, bZoomReset, bZoomIn, bFocus, bFull);
  top.append(nm, ctl);

  const stats = document.createElement('div');
  stats.className = 'stats';
  const statsLine = document.createElement('div');
  statsLine.className = 'stats-line';
  const statsList = document.createElement('dl');
  statsList.className = 'kv';
  stats.append(statsLine, statsList);

  el.append(video, top, stats);
  el.addEventListener('click', () => toggleFocus(id));
  el.addEventListener('dblclick', () => toggleFullscreen(el));
  el.addEventListener('keydown', (e) => {
    if (e.target === el && (e.key === 'Enter' || e.key === ' ')) {
      e.preventDefault();
      toggleFocus(id);
    }
  });

  els.grid.appendChild(el);

  // Segura o mínimo possível de vídeo na memória (menos atraso).
  if (s.lowLatency && track.receiver) {
    try { track.receiver.jitterBufferTarget = 0; } catch (_) { /* navegador sem suporte */ }
    try { track.receiver.playoutDelayHint = 0; } catch (_) { /* navegador sem suporte */ }
  }

  const stop = participant.isLocal ? () => {} : pollReceiverStats(track, (rows, brief) => {
    renderKv(statsList, rows);
    renderBrief(statsLine, brief);
  });
  tiles.set(id, { el, video, track, stop });
  if (!isCamera && audioByPeer.has(participant.identity)) el.classList.add('has-audio');
  if (participant.isLocal) { stats.remove(); bStats.remove(); }

  updateGrid();
  renderPeople();
}

function removeTile(id) {
  const t = tiles.get(id);
  if (!t) return;
  t.stop();
  t.track.detach().forEach((e) => { if (e !== t.video) e.remove(); });
  if (document.fullscreenElement === t.el) document.exitFullscreen().catch(() => {});
  t.el.remove();
  tiles.delete(id);
  if (focusedId === id) focusedId = null;
  updateGrid();
  renderPeople();
}

function toggleFocus(id) {
  if (!tiles.has(id) || tiles.size < 2) return;
  focusedId = focusedId === id ? null : id;
  updateGrid();
}

function toggleFullscreen(el) {
  if (document.fullscreenElement === el) document.exitFullscreen().catch(() => {});
  else el.requestFullscreen().catch(() => {});
}

function updateGrid() {
  const count = tiles.size;
  els.grid.dataset.count = String(count);
  els.grid.classList.toggle('has-focus', !!focusedId && count > 1);
  tiles.forEach((t, id) => t.el.classList.toggle('focused', id === focusedId && count > 1));
  els.grid.hidden = count === 0;
  els.empty.hidden = count > 0;

  const sharing = !!localShareTrack;
  els.emptyTitle.textContent = sharing ? 'Você está compartilhando' : 'Ninguém está compartilhando';
  els.emptyText.textContent = sharing
    ? 'Sua própria tela não aparece aqui, para não virar um espelho infinito. Quem está na sala já consegue ver.'
    : 'Compartilhe sua tela ou ligue a câmera. Os vídeos da sala aparecem aqui.';
}

// O app do Linux codifica só nos codecs que anuncia, em uma camada.
function videoPublishOptions() {
  const { codec, simulcast } = getSettings();
  const native = window.api.nativeVideoCodecs;
  if (!native) return { videoCodec: codec, simulcast };
  return { videoCodec: native.includes(codec) ? codec : native[0], simulcast: false };
}

// ---------- Câmera ----------

async function listCameras() {
  const selected = els.cameraDevice.value || getSettings().cameraDeviceId || '';
  els.cameraDevice.replaceChildren(new Option('Câmera padrão', ''));
  try {
    const devices = await navigator.mediaDevices.enumerateDevices();
    devices.filter((device) => device.kind === 'videoinput').forEach((device, index) => {
      if (device.deviceId) {
        els.cameraDevice.add(new Option(device.label || `Câmera ${index + 1}`, device.deviceId));
      }
    });
    if ([...els.cameraDevice.options].some((option) => option.value === selected)) {
      els.cameraDevice.value = selected;
    }
  } catch (err) {
    els.cameraHint.textContent = `Não foi possível listar as câmeras. A câmera padrão ainda pode funcionar. ${friendlyError(err)}`;
  }
}

async function openCameraPicker() {
  if (!room || cameraBusy || els.cameraPicker.open) return;
  const activeRoom = room;
  els.camera.disabled = true;
  els.cameraHint.textContent = 'A câmera será mostrada na sala sem usar o microfone.';
  els.cameraPickerStart.disabled = false;
  try {
    await listCameras();
    if (room === activeRoom && !els.cameraPicker.open) els.cameraPicker.showModal();
  } finally {
    els.camera.disabled = false;
  }
}

async function detectCameras() {
  els.cameraDetect.disabled = true;
  els.cameraPickerStart.disabled = true;
  let stream;
  try {
    // O navegador só diz o nome das câmeras depois da permissão. No Linux, a
    // lista vem do próprio app e já está completa.
    if (!window.api.nativeVideoCodecs) {
      stream = await navigator.mediaDevices.getUserMedia({ video: true, audio: false });
    }
    await listCameras();
    els.cameraHint.textContent = 'Escolha o dispositivo. A câmera será mostrada sem o microfone.';
  } catch (err) {
    els.cameraHint.textContent = `Não foi possível acessar as câmeras. ${friendlyError(err)}`;
  } finally {
    stream?.getTracks().forEach((track) => track.stop());
    els.cameraDetect.disabled = false;
    els.cameraPickerStart.disabled = false;
  }
}

async function startCamera() {
  if (!room || cameraBusy) return;
  const activeRoom = room;
  const deviceId = els.cameraDevice.value;
  cameraBusy = true;
  els.cameraPickerStart.disabled = true;
  els.camera.disabled = true;
  try {
    const pub = await activeRoom.localParticipant.setCameraEnabled(
      true,
      deviceId ? { deviceId: { exact: deviceId } } : undefined,
      videoPublishOptions()
    );
    if (!pub || !pub.track) throw new Error('Não foi possível publicar a câmera.');
    if (room !== activeRoom || !els.cameraPicker.open) {
      try { await activeRoom.localParticipant.unpublishTrack(pub.track); } catch (_) { /* sala encerrada */ }
      pub.track.stop();
      return;
    }
    localCameraTrack = pub.track;
    saveSettings({ cameraDeviceId: deviceId });
    addTile(activeRoom.localParticipant, pub.track, Track.Source.Camera);
    watchCamera(pub.track);
    els.cameraPicker.close();
    els.camera.hidden = true;
    els.cameraStop.hidden = false;
    renderPeople();
    toast('Câmera ligada', { kind: 'ok' });
  } catch (err) {
    console.error(err);
    els.cameraHint.textContent = `Não foi possível ligar a câmera. ${friendlyError(err)}`;
    els.cameraPickerStart.disabled = false;
  } finally {
    cameraBusy = false;
    els.camera.disabled = false;
  }
}

function watchCamera(track) {
  const capture = track.mediaStreamTrack;
  capture.addEventListener('ended', ({ reason }) => {
    if (localCameraTrack !== track || track.mediaStreamTrack !== capture) return;
    if (reason) toast(reason, { kind: 'warn' });
    void stopCamera();
  }, { once: true });
  previewCamera();
}

// A própria câmera, só enquanto a janela aparece.
function previewCamera() {
  if (!localCameraTrack) return;
  window.api.setPreview?.(localCameraTrack.mediaStreamTrack, !document.hidden)
    ?.catch((err) => console.warn('Prévia da câmera:', err));
}

async function stopCamera() {
  const track = localCameraTrack;
  if (!track) return;
  localCameraTrack = null;
  if (room) {
    try { await room.localParticipant.unpublishTrack(track); } catch (_) { /* sala pode ter fechado */ }
  }
  track.stop();
  onCameraEnded();
}

function onCameraEnded() {
  if (localCameraTrack) {
    localCameraTrack.stop();
    localCameraTrack = null;
  }
  if (room) removeTile(tileId(room.localParticipant, Track.Source.Camera));
  els.camera.hidden = false;
  els.cameraStop.hidden = true;
  renderPeople();
}

// ---------- Escolher e compartilhar a própria tela ----------

async function openPicker(mode = 'start') {
  if (!room || leaving || shareBusy || shareStopping || els.picker.open) return;
  if (mode === 'switch' && !localShareTrack) return;
  pickerMode = mode;
  const switching = mode === 'switch';
  pickedSourceId = switching ? activeSourceId : null;
  const s = getSettings();
  els.pkQuality.value = s.quality;
  els.pkHint.value = s.hint;
  els.pkAudio.checked = supportsScreenAudio && s.shareAudio;
  els.pkAudio.disabled = !supportsScreenAudio;
  els.pkAudio.closest('label').hidden = !supportsScreenAudio;
  document.querySelector('.picker-opts').hidden = switching;
  els.pickerTitle.textContent = switching ? 'Trocar tela' : 'Escolher o que compartilhar';
  els.pickerDescription.textContent = switching
    ? 'A transmissão atual continua até você confirmar. O áudio será mantido.'
    : 'Escolha uma tela inteira ou uma janela.';
  els.pickerStart.textContent = switching ? 'Trocar tela' : 'Começar a compartilhar';
  els.pickerStart.disabled = true;
  document.querySelector('.picker-bar').hidden = usesWaylandPortal || usesSystemPicker;
  els.pickerGrid.hidden = usesWaylandPortal || usesSystemPicker;
  els.picker.showModal();
  if (usesWaylandPortal || usesSystemPicker) {
    document.querySelector('.picker-bar').hidden = true;
    els.pickerGrid.hidden = true;
    els.pickerHint.textContent = usesWaylandPortal
      ? 'Escolha a tela ou janela no portal do sistema ao confirmar.'
      : 'O seletor do sistema será aberto ao confirmar.';
    els.pickerStart.disabled = false;
  } else {
    await loadSources();
  }
}

async function loadSources() {
  const generation = ++sourcesGeneration;
  els.pickerStart.disabled = true;
  els.pickerGrid.replaceChildren(Object.assign(document.createElement('p'), {
    className: 'hint', textContent: 'Procurando telas e janelas',
  }));
  try {
    const sources = await window.api.listSources();
    if (generation !== sourcesGeneration || !els.picker.open) return;
    pickerSources = sources;
  } catch (err) {
    if (generation !== sourcesGeneration || !els.picker.open) return;
    pickerSources = [];
    els.pickerGrid.replaceChildren(Object.assign(document.createElement('p'), {
      className: 'form-error', textContent: `Não foi possível listar as telas. ${friendlyError(err)}`,
    }));
    return;
  }
  if (!pickerSources.some((x) => x.id === pickedSourceId)) pickedSourceId = null;
  if (!pickerSources.some((x) => x.kind === pickerKind)) {
    pickerKind = pickerSources.some((x) => x.kind === 'screen') ? 'screen' : 'window';
  }
  renderSources();
}

function renderSources() {
  els.tabScreen.setAttribute('aria-selected', String(pickerKind === 'screen'));
  els.tabWindow.setAttribute('aria-selected', String(pickerKind === 'window'));

  const list = pickerSources.filter((x) => x.kind === pickerKind);
  if (!list.length) {
    els.pickerGrid.replaceChildren(Object.assign(document.createElement('p'), {
      className: 'hint',
      textContent: pickerKind === 'screen' ? 'Nenhuma tela encontrada.' : 'Nenhuma janela aberta encontrada.',
    }));
  } else {
    const frag = document.createDocumentFragment();
    list.forEach((src) => {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = 'source';
      b.setAttribute('role', 'option');
      b.setAttribute('aria-selected', String(src.id === pickedSourceId));
      const img = document.createElement('img');
      img.src = src.thumbnail;
      img.alt = '';
      const label = document.createElement('span');
      label.className = 'source-name';
      label.append(icon(src.kind === 'screen' ? 'i-screen' : 'i-window'));
      const t = document.createElement('span');
      t.textContent = src.name;
      label.append(t);
      b.append(img, label);
      b.addEventListener('click', () => {
        pickedSourceId = src.id;
        renderSources();
      });
      frag.appendChild(b);
    });
    els.pickerGrid.replaceChildren(frag);
  }

  const picked = pickerSources.find((x) => x.id === pickedSourceId);
  const currentSource = pickerMode === 'switch' && picked?.id === activeSourceId;
  els.pickerStart.disabled = shareBusy || !picked || currentSource;
  els.pickerHint.textContent = currentSource ? 'Essa tela já está sendo compartilhada.'
    : picked ? `Escolhido: ${picked.name}` : 'Escolha uma tela ou janela.';
}


// Recebe PCM float32 estéreo (48 kHz), monta uma faixa de áudio e publica-a
// como ScreenShareAudio no LiveKit.
async function startScreenAudioTrack() {
  if (!room) throw new Error('Você não está conectado à sala.');
  const activeRoom = room;
  const generation = shareGeneration;
  const ensureCurrent = () => {
    if (room !== activeRoom || leaving || generation !== shareGeneration || !localShareTrack) {
      throw new Error('A transmissão foi encerrada.');
    }
  };
  await stopScreenAudioTrack();
  ensureCurrent();
  if (window.api.captureScreenAudio) return publishNativeScreenAudio(activeRoom, ensureCurrent);

  const context = new AudioContext({ sampleRate: 48000, latencyHint: 'interactive' });
  let node = null;
  let track = null;
  let published = false;
  let earlyAudioError = '';
  try {
    await context.audioWorklet.addModule('./js/pcm-audio-worklet.js');
    ensureCurrent();
    node = new AudioWorkletNode(context, 'pcm-stream-processor', {
      numberOfInputs: 0,
      numberOfOutputs: 1,
      outputChannelCount: [2],
    });
    const destination = context.createMediaStreamDestination();
    node.connect(destination);

    await window.api.onScreenAudioChunk((data) => {
      if (!node) return;
      let buffer;
      if (data instanceof ArrayBuffer) {
        buffer = data;
      } else if (ArrayBuffer.isView(data)) {
        buffer = data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength);
      } else {
        return;
      }
      try { node.port.postMessage(buffer, [buffer]); } catch (_) { /* descarta bloco inválido/atrasado */ }
    });

    if (window.api.onScreenAudioError) {
      screenAudioErrorUnsubscribe = await window.api.onScreenAudioError((message) => {
        if (!excludedAudioTrack) {
          earlyAudioError = message;
          return;
        }
        void stopScreenAudioTrack().then(() => {
          toast(`A captura de áudio foi interrompida; a tela continua compartilhada. ${friendlyError({ message })}`, { kind: 'warn' });
        });
      });
    }

    await context.resume();
    ensureCurrent();
    await window.api.startScreenAudio();
    ensureCurrent();
    track = destination.stream.getAudioTracks()[0];
    if (!track) throw new Error('Não foi possível criar a faixa de áudio.');
    await activeRoom.localParticipant.publishTrack(track, { source: Track.Source.ScreenShareAudio });
    published = true;
    ensureCurrent();
    if (earlyAudioError) throw new Error(friendlyError({ message: earlyAudioError }));

    screenAudioContext = context;
    screenAudioNode = node;
    excludedAudioTrack = track;
  } catch (err) {
    if (published) {
      try { await activeRoom.localParticipant.unpublishTrack(track, false); } catch (_) { /* sala encerrada */ }
    }
    window.api.removeScreenAudioChunkListener();
    if (screenAudioErrorUnsubscribe) screenAudioErrorUnsubscribe();
    screenAudioErrorUnsubscribe = null;
    try { await window.api.stopScreenAudio(); } catch (_) { /* captura pode não ter iniciado */ }
    if (track) { try { track.stop(); } catch (_) { /* ignora */ } }
    if (context.state !== 'closed') { try { await context.close(); } catch (_) { /* ignora */ } }
    throw err;
  }
}

// No Linux o app já entrega uma faixa pronta, codificada em estéreo.
async function publishNativeScreenAudio(activeRoom, ensureCurrent) {
  const track = await window.api.captureScreenAudio();
  try {
    ensureCurrent();
    await activeRoom.localParticipant.publishTrack(track, {
      source: Track.Source.ScreenShareAudio,
      audioPreset: { maxBitrate: 160_000 },
      forceStereo: true,
      dtx: false,
      red: false,
    });
    ensureCurrent();
    if (track.readyState === 'ended') throw new Error('A captura de áudio parou.');
  } catch (err) {
    try { await activeRoom.localParticipant.unpublishTrack(track, false); } catch (_) { /* não publicada */ }
    track.stop();
    throw err;
  }
  excludedAudioTrack = track;
  track.addEventListener('ended', (event) => {
    if (excludedAudioTrack !== track) return;
    void stopScreenAudioTrack().then(() => {
      toast(`O áudio parou; a tela continua compartilhada. ${event.reason || ''}`.trim(), { kind: 'warn' });
    });
  }, { once: true });
}

async function stopScreenAudioTrack() {
  // Zera o estado antes do primeiro await para tornar chamadas simultâneas idempotentes.
  const track = excludedAudioTrack;
  const context = screenAudioContext;
  excludedAudioTrack = null;
  screenAudioContext = null;
  screenAudioNode = null;

  if (window.api && window.api.removeScreenAudioChunkListener) {
    window.api.removeScreenAudioChunkListener();
  }
  if (screenAudioErrorUnsubscribe) {
    try { screenAudioErrorUnsubscribe(); } catch (_) { /* pode já ter sido removido */ }
    screenAudioErrorUnsubscribe = null;
  }
  if (window.api && window.api.stopScreenAudio) {
    try { await window.api.stopScreenAudio(); } catch (_) { /* pode já estar parado */ }
  }
  if (track) {
    if (room) {
      try { await room.localParticipant.unpublishTrack(track, false); } catch (_) { /* pode já ter sido removida */ }
    }
    try { track.stop(); } catch (_) { /* ignora */ }
  }
  if (context && context.state !== 'closed') {
    try { await context.close(); } catch (_) { /* ignora */ }
  }
}

async function startShare() {
  if (!room || leaving || shareBusy || shareStopping || !els.picker.open || (!usesWaylandPortal && !usesSystemPicker && !pickedSourceId)) return;
  if (pickerMode === 'switch') return switchShare();
  if (localShareTrack) return;
  const activeRoom = room;
  const generation = ++shareGeneration;
  const sourceId = pickedSourceId;
  const s = getSettings();
  const qualityKey = els.pkQuality.value;
  const hint = els.pkHint.value;
  const withAudio = supportsScreenAudio && els.pkAudio.checked;
  const q = QUALITY[qualityKey];

  shareBusy = true;
  els.pickerStart.disabled = true;
  let publishedTrack = null;
  try {
    if (!usesWaylandPortal && !usesSystemPicker && !await window.api.selectSource(sourceId, false)) {
      throw new Error('Essa fonte não está mais disponível. Atualize a lista.');
    }
    if (room !== activeRoom || leaving || generation !== shareGeneration || !els.picker.open) return;

    // Configuração de compartilhamento de tela com suporte otimizado para GPU/Hardware
    const pub = await activeRoom.localParticipant.setScreenShareEnabled(
      true,
      {
        audio: false, // a faixa de áudio do sistema é publicada separadamente
        contentHint: hint, // 'motion' = fluidez, 'detail' = nitidez
        resolution: { width: q.width, height: q.height, frameRate: q.fps },
        ...(q.width === 0 ? { video: { frameRate: { ideal: q.fps, max: q.fps } } } : {}),
      },
      {
        ...videoPublishOptions(),
        screenShareEncoding: { maxBitrate: q.bitrate, maxFramerate: q.fps },
        // Se a rede piorar, baixa a resolução em vez de travar os frames
        degradationPreference: 'maintain-framerate',
      }
    );
    if (!pub?.track) throw new Error('Não foi possível publicar a tela.');
    publishedTrack = pub.track;
    if (room !== activeRoom || leaving || generation !== shareGeneration || !els.picker.open) {
      try { await activeRoom.localParticipant.unpublishTrack(publishedTrack); } catch (_) { /* sala encerrada */ }
      publishedTrack.stop();
      return;
    }
    localShareTrack = publishedTrack;
    shareOptions = { quality: qualityKey, hint };
    activeSourceId = sourceId;
    watchShareCapture(publishedTrack, publishedTrack.mediaStreamTrack);
    let audioError = '';
    if (withAudio) {
      try {
        await startScreenAudioTrack();
      } catch (err) {
        console.error('Áudio do computador desativado:', err);
        audioError = friendlyError(err);
      }
    }
    if (room !== activeRoom || leaving || generation !== shareGeneration || localShareTrack !== publishedTrack) return;
    saveSettings({ quality: qualityKey, hint, shareAudio: withAudio });
    els.picker.close();

    if (stopOwnStats) stopOwnStats();
    stopOwnStats = pollSenderStats(publishedTrack, (rows) => renderKv(els.ownStats, rows));
    els.ownSource.textContent = pickerSources.find((source) => source.id === sourceId)?.name
      || publishedTrack.mediaStreamTrack.label || 'Tela do sistema';
    els.own.hidden = false;
    els.ownStats.hidden = !getSettings().showStats;
    els.share.hidden = true;
    els.switch.hidden = false;
    els.stop.hidden = false;
    els.preview.hidden = false;
    updateGrid();
    renderPeople();
    toast(audioError
      ? `Tela compartilhada; não foi possível iniciar o áudio. ${audioError}`
      : 'Você está compartilhando a tela', { kind: audioError ? 'warn' : 'ok' });
  } catch (err) {
    console.error(err);
    if (room !== activeRoom || generation !== shareGeneration) return;
    if (publishedTrack) {
      try { await activeRoom.localParticipant.unpublishTrack(publishedTrack); } catch (_) { /* desconectado */ }
      publishedTrack.stop();
      onShareEnded();
    }
    // Fechar o seletor do sistema é desistir, não um erro.
    if (!publishedTrack && err.name === 'NotAllowedError' && (usesWaylandPortal || usesSystemPicker)) return;
    toast(`Não foi possível compartilhar. ${friendlyError(err)}`, { kind: 'error' });
  } finally {
    shareBusy = false;
    if (els.picker.open) {
      if (usesWaylandPortal || usesSystemPicker) els.pickerStart.disabled = false;
      else renderSources();
    }
  }
}

function watchShareCapture(track, capture) {
  capture.addEventListener('ended', (event) => {
    if (localShareTrack !== track || track.mediaStreamTrack !== capture) return;
    void stopShare();
    if (event.reason) toast(`A transmissão parou. ${event.reason}`, { kind: 'warn' });
  }, { once: true });
  if (showOwnPreview) showPreviewOf(track, true);
}

function showPreviewOf(track, enabled) {
  window.api.setPreview?.(track.mediaStreamTrack, enabled)?.catch((err) => console.warn('Prévia:', err));
}

async function switchShare() {
  const activeRoom = room;
  const track = localShareTrack;
  if (!activeRoom || !track || leaving || shareBusy || !shareOptions || !els.picker.open) return;
  const generation = ++shareGeneration;
  const sourceId = pickedSourceId;
  if (!usesWaylandPortal && !usesSystemPicker && (!sourceId || sourceId === activeSourceId)) return;
  const previousCapture = track.mediaStreamTrack;
  const q = QUALITY[shareOptions.quality];
  const hint = shareOptions.hint;
  const isCurrent = () => room === activeRoom && !leaving
    && localShareTrack === track && generation === shareGeneration;
  let stream;
  let replacement;
  shareBusy = true;
  els.pickerStart.disabled = true;
  els.switch.disabled = true;
  try {
    if (!usesWaylandPortal && !usesSystemPicker && !await window.api.selectSource(sourceId, false)) {
      throw new Error('Essa fonte não está mais disponível. Atualize a lista.');
    }
    if (!isCurrent() || !els.picker.open) return;
    stream = await navigator.mediaDevices.getDisplayMedia({
      audio: false,
      video: {
        ...(q.width ? { width: { max: q.width }, height: { max: q.height } } : {}),
        frameRate: { ideal: q.fps, max: q.fps },
      },
    });
    replacement = stream.getVideoTracks()[0];
    if (!replacement || replacement.readyState === 'ended') throw new Error('A nova captura não está disponível.');
    if (!isCurrent() || !els.picker.open) return;
    replacement.contentHint = hint;
    // Mantém a publicação, o sender e a faixa de áudio. O SDK só para a
    // captura anterior depois que o sender aceita a nova faixa de vídeo.
    await track.replaceTrack(replacement, false);
    if (!isCurrent()) return;
    watchShareCapture(track, replacement);
    activeSourceId = sourceId;
    els.ownSource.textContent = pickerSources.find((source) => source.id === sourceId)?.name
      || replacement.label || 'Tela do sistema';
    if (els.picker.open) els.picker.close();
    toast('Tela trocada. A transmissão continua.', { kind: 'ok' });
  } catch (err) {
    if (!isCurrent()) return;
    // replaceTrack pode concluir a troca e falhar apenas ao atualizar os
    // parâmetros do encoder. Nesse caso, a nova captura já está em uso.
    if (replacement && track.mediaStreamTrack === replacement) {
      watchShareCapture(track, replacement);
      activeSourceId = sourceId;
      els.ownSource.textContent = replacement.label || 'Tela do sistema';
      if (els.picker.open) els.picker.close();
      toast('Tela trocada; não foi possível ajustar o encoder. Confira seu envio.', { kind: 'warn' });
    } else if (err.name !== 'NotAllowedError' && err.name !== 'AbortError') {
      console.error(err);
      toast(`Não foi possível trocar a tela. A transmissão atual continua. ${friendlyError(err)}`, { kind: 'error' });
    }
  } finally {
    // Também libera capturas que chegaram depois de cancelar ou sair da sala.
    stream?.getTracks().forEach((capture) => {
      if (!isCurrent() || capture !== track.mediaStreamTrack) capture.stop();
    });
    if (track.mediaStreamTrack !== previousCapture) previousCapture.stop();
    shareBusy = false;
    els.switch.disabled = false;
    if (els.picker.open) {
      if (usesWaylandPortal || usesSystemPicker) els.pickerStart.disabled = false;
      else renderSources();
    }
  }
}

async function stopShare() {
  if (shareStopping) return;
  shareStopping = true;
  const activeRoom = room;
  els.share.disabled = true;
  onShareEnded();
  try {
    if (activeRoom) await activeRoom.localParticipant.setScreenShareEnabled(false);
  } catch (_) { /* a publicação pode já ter sido removida */ }
  finally {
    shareStopping = false;
    els.share.disabled = false;
  }
}

function onShareEnded() {
  void stopScreenAudioTrack();
  if (stopOwnStats) { stopOwnStats(); stopOwnStats = null; }
  if (room && showOwnPreview) removeTile(tileId(room.localParticipant, Track.Source.ScreenShare));
  localShareTrack = null;
  shareGeneration++;
  shareOptions = null;
  activeSourceId = null;
  if (els.picker.open) els.picker.close();
  showOwnPreview = false;
  els.preview.hidden = true;
  els.preview.textContent = 'Mostrar minha tela';
  els.preview.setAttribute('aria-pressed', 'false');
  els.own.hidden = true;
  els.share.hidden = false;
  els.switch.hidden = true;
  els.stop.hidden = true;
  updateGrid();
}

// ---------- Atualizações ----------

let updaterUiState = { status: 'idle' };

function renderUpdaterStatus(state) {
  if (!state || typeof state.status !== 'string') return;
  updaterUiState = state;

  if (els.stUpdateVersion) {
    els.stUpdateVersion.textContent = 'Versão instalada: ' + (state.currentVersion || 'desconhecida');
  }

  const messages = {
    idle: 'O aplicativo procura atualizações ao iniciar. Você também pode verificar manualmente.',
    checking: 'Procurando atualizações…',
    available: 'A versão ' + (state.version || 'nova') + ' está disponível. Clique em “Baixar atualização” quando quiser.',
    downloading: 'Baixando atualização… ' + (state.percent || 0) + '%',
    downloaded: 'A versão ' + (state.version || 'nova') + ' foi baixada. Clique para reiniciar e instalar.',
    'not-available': 'Você já está na versão mais recente (' + (state.currentVersion || 'instalada') + ').',
    dev: 'O atualizador só funciona na versão instalada; npm start não pode instalar atualizações.',
    unsupported: 'Atualização automática indisponível no Linux. Instale uma nova versão manualmente.',
    error: 'Não foi possível atualizar: ' + (state.error || 'erro desconhecido'),
  };
  els.stUpdateStatus.textContent = messages[state.status] || 'Estado do atualizador desconhecido.';
  const busy = state.status === 'checking' || state.status === 'downloading';
  els.stUpdateCheck.disabled = busy || state.status === 'downloaded';
  const canAct = state.status === 'available' || state.status === 'downloaded';
  els.stUpdateAction.hidden = !canAct;
  els.stUpdateAction.disabled = busy;
  els.stUpdateAction.textContent = state.status === 'downloaded'
    ? 'Reiniciar e instalar'
    : 'Baixar atualização';
}

// ---------- Configurações ----------

function fillSettings() {
  const s = getSettings();
  els.stServerUrl.value = s.serverUrl;
  els.stAccessCode.value = s.accessCode;
  els.stCodec.value = videoPublishOptions().videoCodec;
  els.stSimulcast.checked = s.simulcast;
  els.stStats.checked = s.showStats;
  els.stLowLatency.checked = s.lowLatency;
  els.stCheckResult.textContent = '';
  $('st-local').disabled = !!room;
  localServer.refresh();
}

function openSettings() {
  fillSettings();
  setSettingsTab('general');
  els.settings.showModal();
  refreshGpuStatus();
}

async function refreshGpuStatus() {
  els.stGpuStatus.textContent = 'Consultando a codificação de vídeo…';
  try {
    const gpu = await window.api.getGpuStatus();
    if ('encoder' in gpu) {
      els.stGpuStatus.textContent = nativeEncoderStatus(gpu);
      return;
    }
    const enabled = ['enabled', 'enabled_on', 'enabled_force', 'enabled_force_on', 'enabled_readback'].includes(gpu.videoEncode);
    if (!gpu.hardwareAcceleration) {
      els.stGpuStatus.textContent = 'Aceleração gráfica desativada neste dispositivo. Abra o diagnóstico para mais detalhes.';
    } else if (enabled) {
      els.stGpuStatus.textContent = 'Video Encode disponível no Chromium. Confira o encoder em "Seu envio" durante a transmissão.';
    } else if (gpu.videoEncode === 'unknown') {
      els.stGpuStatus.textContent = 'O Chromium não informou o estado de Video Encode. Abra o diagnóstico para mais detalhes.';
    } else {
      els.stGpuStatus.textContent = `Video Encode indisponível no Chromium (${gpu.videoEncode}). Abra o diagnóstico para mais detalhes.`;
    }
  } catch (_) {
    els.stGpuStatus.textContent = 'Não foi possível consultar a GPU. Abra o diagnóstico para mais detalhes.';
  }
}

function nativeEncoderStatus({ videoEncode, encoder }) {
  if (videoEncode === 'enabled') return `A placa de vídeo codifica a transmissão: ${encoder}.`;
  if (videoEncode === 'software') {
    return `O processador codifica a transmissão (${encoder}). Para usar a placa de vídeo, instale o driver VA-API (AMD e Intel) ou NVENC (NVIDIA) e o pacote "bad" de plugins do GStreamer.`;
  }
  return 'Nenhum encoder de vídeo foi encontrado. Instale os pacotes "bad" e "ugly" de plugins do GStreamer para compartilhar a tela.';
}

// Tira da tela o que não muda nada neste sistema.
function hideUnusedSettings() {
  const native = window.api.nativeVideoCodecs;
  if (!native) return;
  [...els.stCodec.options].forEach((option) => { if (!native.includes(option.value)) option.remove(); });
  els.stSimulcastOption.hidden = true;
  els.stGpu.hidden = true;
}

function setSettingsTab(tab) {
  const tabs = {
    general: [els.settingsTabGeneral, els.settingsPaneGeneral],
    look: [els.settingsTabLook, els.settingsPaneLook],
    updates: [els.settingsTabUpdates, els.settingsPaneUpdates],
  };
  Object.entries(tabs).forEach(([name, [button, pane]]) => {
    button.setAttribute('aria-selected', String(name === tab));
    pane.hidden = name !== tab;
  });
}

async function checkServer() {
  els.stCheckResult.className = 'hint';
  els.stCheckResult.textContent = 'Testando';
  try {
    await window.api.checkServer(els.stServerUrl.value);
    els.stCheckResult.className = 'hint ok';
    els.stCheckResult.textContent = 'O servidor respondeu.';
  } catch (err) {
    els.stCheckResult.className = 'hint error';
    els.stCheckResult.textContent = friendlyError(err);
  }
}

function acceptInvite({ serverUrl, accessCode, room: roomName }) {
  void localServer.turnOff();
  saveSettings({ serverUrl, accessCode });
  els.stServerUrl.value = serverUrl;
  els.stAccessCode.value = accessCode;
  if (cleanRoom(roomName)) {
    els.room.value = roomName;
    els.room.dispatchEvent(new Event('input', { bubbles: true }));
  }
  toast('Convite aceito. É só entrar na sala.', { kind: 'ok' });
  if (isTailscaleUrl(serverUrl)) void warnWithoutTailscale();
}

/** O convite é de Tailscale: sem ela ligada a sala não abre. */
async function warnWithoutTailscale() {
  const state = await window.api.localServer?.tailscale();
  if (!state || state === 'on') return;
  toast(state === 'off'
    ? 'Este convite usa o Tailscale: abra-o e entre na sua conta antes de entrar na sala.'
    : 'Este convite usa o Tailscale: instale em tailscale.com/download, entre na sua conta e aceite o compartilhamento de quem convidou.',
  { kind: 'error', sticky: true });
}

async function copyInvite(link) {
  try {
    await navigator.clipboard.writeText(link);
    toast('Convite copiado', { kind: 'ok' });
  } catch (_) {
    toast('Não foi possível copiar o convite', { kind: 'error' });
  }
}

function bindSettings() {
  hideUnusedSettings();
  els.settingsTabGeneral.addEventListener('click', () => setSettingsTab('general'));
  els.settingsTabLook.addEventListener('click', () => setSettingsTab('look'));
  els.settingsTabUpdates.addEventListener('click', () => setSettingsTab('updates'));
  renderThemes(els.stThemes, (theme) => {
    saveSettings({ theme });
    applyTheme(theme);
  });
  [els.stServerUrl, els.room].forEach((field) => field.addEventListener('paste', (event) => {
    const invite = readInvite(event.clipboardData.getData('text'));
    if (!invite) return;
    event.preventDefault();
    acceptInvite(invite);
  }));
  els.stServerUrl.addEventListener('input', () => saveSettings({ serverUrl: els.stServerUrl.value.trim() }));
  els.stAccessCode.addEventListener('input', () => saveSettings({ accessCode: els.stAccessCode.value }));
  els.stCodec.addEventListener('change', () => saveSettings({ codec: els.stCodec.value }));
  els.stSimulcast.addEventListener('change', () => saveSettings({ simulcast: els.stSimulcast.checked }));
  els.stLowLatency.addEventListener('change', () => saveSettings({ lowLatency: els.stLowLatency.checked }));
  els.stStats.addEventListener('change', () => {
    saveSettings({ showStats: els.stStats.checked });
    tiles.forEach((t) => { t.el.dataset.stats = els.stStats.checked ? 'on' : 'off'; });
    els.ownStats.hidden = !els.stStats.checked;
  });
  els.stCheck.addEventListener('click', checkServer);
  els.stGpu.addEventListener('click', async () => {
    const opened = await window.api.openGpuDiagnostics();
    if (!opened) toast('Confira o encoder e a codificação em Seu envio durante a transmissão.');
  });

  els.stUpdateCheck.addEventListener('click', async () => {
    renderUpdaterStatus({ ...updaterUiState, status: 'checking', error: null, percent: 0 });
    try {
      renderUpdaterStatus(await window.api.checkForUpdates());
    } catch (err) {
      renderUpdaterStatus({ status: 'error', currentVersion: updaterUiState.currentVersion, error: friendlyError(err) });
    }
  });
  els.stUpdateAction.addEventListener('click', async () => {
    try {
      if (updaterUiState.status === 'available') await window.api.downloadUpdate();
      else if (updaterUiState.status === 'downloaded') await window.api.installUpdate();
    } catch (err) {
      renderUpdaterStatus({ status: 'error', currentVersion: updaterUiState.currentVersion, error: friendlyError(err) });
    }
  });
  window.api.onUpdaterStatus(renderUpdaterStatus);
  window.api.getUpdaterStatus().then(renderUpdaterStatus).catch(() => {});
  els.settingsBtn.addEventListener('click', openSettings);
  els.settingsClose.addEventListener('click', () => els.settings.close());
  els.settingsDone.addEventListener('click', () => els.settings.close());
}

// ---------- Início ----------

function closeOnBackdrop(dialog) {
  dialog.addEventListener('click', (e) => { if (e.target === dialog) dialog.close(); });
}

/** A primeira pintura revela a janela, que nasce escondida para não piscar. */
async function paintWindow() {
  const paint = () => window.api.paintWindow?.(themeColors());
  document.addEventListener('themechange', paint);
  document.body.getBoundingClientRect(); // o layout pede as fontes
  await Promise.race([document.fonts.ready, new Promise((resolve) => setTimeout(resolve, 500))]);
  await paint();
}

function init(importedSettings) {
  const s = loadSettings(importedSettings);
  els.name.value = s.name;
  els.room.value = s.room;
  const recentRooms = readRecentRooms();
  if (s.room && !recentRooms.some((item) => item.name === s.room)) recentRooms.push({ name: s.room });
  renderRecentRooms(recentRooms.slice(0, 8));

  els.form.addEventListener('submit', joinRoom);
  // Os dois pontos do mapa levam o nome de quem entra e o da sala.
  const nameMap = () => {
    $('map-name').textContent = els.name.value.trim().slice(0, 18) || 'você';
    $('map-room').textContent = els.room.value.trim().slice(0, 22) || 'sala';
  };
  els.form.addEventListener('input', nameMap);
  nameMap();
  els.chatForm.addEventListener('submit', sendChatMessage);
  els.leave.addEventListener('click', leaveRoom);
  els.share.addEventListener('click', () => openPicker('start'));
  els.switch.addEventListener('click', () => openPicker('switch'));
  els.stop.addEventListener('click', stopShare);
  els.preview.addEventListener('click', () => {
    if (!room || !localShareTrack) return;
    showOwnPreview = !showOwnPreview;
    els.preview.textContent = showOwnPreview ? 'Esconder minha tela' : 'Mostrar minha tela';
    els.preview.setAttribute('aria-pressed', String(showOwnPreview));
    showPreviewOf(localShareTrack, showOwnPreview);
    if (showOwnPreview) addTile(room.localParticipant, localShareTrack, Track.Source.ScreenShare);
    else removeTile(tileId(room.localParticipant, Track.Source.ScreenShare));
  });
  els.camera.addEventListener('click', openCameraPicker);
  els.cameraStop.addEventListener('click', stopCamera);
  document.addEventListener('visibilitychange', previewCamera);
  els.cameraPickerStart.addEventListener('click', startCamera);
  els.cameraDetect.addEventListener('click', detectCameras);
  els.cameraPickerCancel.addEventListener('click', () => els.cameraPicker.close());
  els.cameraPickerClose.addEventListener('click', () => els.cameraPicker.close());

  els.copyRoom.addEventListener('click', async () => {
    const invite = localServer.invite();
    if (invite) return void await copyInvite(invite);
    try {
      await window.api.copyRoomName(els.roomName.textContent);
      toast('Nome da sala copiado', { kind: 'ok' });
    } catch (_) {
      toast('Não foi possível copiar o nome da sala', { kind: 'error' });
    }
  });

  els.pickerStart.addEventListener('click', startShare);
  els.pickerCancel.addEventListener('click', () => els.picker.close());
  els.pickerClose.addEventListener('click', () => els.picker.close());
  els.pickerRefresh.addEventListener('click', loadSources);
  [els.tabScreen, els.tabWindow].forEach((tab) => tab.addEventListener('click', () => {
    pickerKind = tab.dataset.kind;
    renderSources();
  }));
  closeOnBackdrop(els.picker);
  closeOnBackdrop(els.cameraPicker);
  closeOnBackdrop(els.settings);

  localServer = createLocalServer({
    api: window.api.localServer,
    els: {
      option: $('st-local-option'), toggle: $('st-local'), panel: $('st-local-panel'), status: $('st-local-status'),
      ready: $('st-local-ready'), network: $('st-local-network'), code: $('st-local-code'), copy: $('st-local-copy'),
      port: $('st-local-port'), hosted: $('st-server-fields'),
      tailscale: $('st-tailscale'), tailscaleOpen: $('st-tailscale-open'), firewall: $('st-local-firewall'),
    },
    getSettings,
    saveSettings,
    getRoom: () => (room ? els.roomName.textContent : cleanRoom(els.room.value)),
    copy: copyInvite,
  });
  localServer.refresh();
  bindSettings();
  setView('lobby');
  updateGrid();

  if (window.api && window.api.getAppInfo) {
    window.api.getAppInfo().then((info) => {
      appPlatform = info.platform;
      usesWaylandPortal = !!info.isWayland;
      usesSystemPicker = !!info.usesSystemPicker;
      supportsScreenAudio = info.supportsScreenAudio ?? info.platform === 'win32';
      els.appVersion.textContent = `Versão ${info.version}`;
      if (els.stUpdateVersion) els.stUpdateVersion.textContent = `Versão instalada: ${info.version}`;
    }).catch(() => {});
  }
}

async function startApp() {
  let importedSettings;
  if (window.api?.loadLegacySettings) {
    try {
      importedSettings = await window.api.loadLegacySettings();
    } catch (_) { /* a sala continua disponível se a importação falhar */ }
  }
  init(importedSettings);
  await paintWindow();
}

if (window.api?.onUpdaterStatus) void startApp();

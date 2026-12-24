/* global LivekitClient */
'use strict';

const { Room, RoomEvent, Track } = LivekitClient;
const CHAT_TOPIC = 'getscreenshare-chat-v1';
const ROOM_RE = /^[\p{L}\p{N}_\- ]{1,64}$/u;
const $ = (id) => document.getElementById(id);

const els = {
  lobby: $('lobby'), form: $('join-form'), name: $('name'), roomInput: $('room'), code: $('access-code'),
  join: $('join-button'), error: $('join-error'), roomView: $('room-view'), roomName: $('room-name'),
  leave: $('leave-button'), peopleCount: $('people-count'), screenCount: $('screen-count'),
  tiles: $('tiles'), empty: $('empty-state'), chat: $('chat-panel'), messages: $('chat-messages'),
  chatForm: $('chat-form'), chatInput: $('chat-input'), chatSend: $('chat-send'),
  status: $('connection-status'), audio: $('audio-sink'), enableAudio: $('enable-audio'), toast: $('toast'),
};

let room = null;
let manualLeave = false;
let toastTimer = null;
const tiles = new Map();
const audioTracks = new Set();

function cleanName(value) {
  return String(value || '').replace(/\s+/g, ' ').trim().slice(0, 40);
}

function showError(message) {
  els.error.textContent = message;
  els.error.hidden = !message;
}

function notify(message) {
  els.toast.textContent = message;
  els.toast.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { els.toast.hidden = true; }, 3800);
}

function setRoomVisible(visible) {
  els.lobby.hidden = visible;
  els.roomView.hidden = !visible;
  document.body.dataset.view = visible ? 'room' : 'lobby';
}

function updateCounts() {
  const count = room ? room.remoteParticipants.size + 1 : 1;
  els.peopleCount.textContent = `${count} ${count === 1 ? 'pessoa' : 'pessoas'}`;
  els.screenCount.textContent = String(tiles.size);
  els.empty.hidden = tiles.size > 0;
}

function addTile(participant, track, source) {
  const id = `${participant.identity}:${source}`;
  if (tiles.has(id)) return;

  const tile = document.createElement('article');
  tile.className = 'tile';
  const video = document.createElement('video');
  video.autoplay = true;
  video.playsInline = true;
  video.muted = true;
  video.setAttribute('aria-label', `Vídeo de ${participant.name || participant.identity}`);
  track.attach(video);

  const label = document.createElement('div');
  label.className = 'tile-label';
  const person = document.createElement('span');
  person.textContent = participant.name || participant.identity;
  const kind = document.createElement('span');
  kind.textContent = source === Track.Source.ScreenShare ? 'Tela' : 'Câmera';
  label.append(person, kind);
  tile.append(video, label);
  els.tiles.append(tile);
  tiles.set(id, { tile, track });
  updateCounts();
}

function removeTile(participant, source) {
  const id = `${participant.identity}:${source}`;
  const item = tiles.get(id);
  if (!item) return;
  item.track.detach().forEach((element) => element.remove());
  item.tile.remove();
  tiles.delete(id);
  updateCounts();
}

function attachAudio(track) {
  const audio = track.attach();
  audio.autoplay = true;
  audio.playsInline = true;
  els.audio.append(audio);
  audioTracks.add(track);
  audio.play().then(() => {
    if (audioTracks.size === 0) els.enableAudio.hidden = true;
  }).catch(() => { els.enableAudio.hidden = false; });
}

function appendMessage(sender, text, timestamp = Date.now()) {
  const item = document.createElement('li');
  item.className = 'message';
  const head = document.createElement('div');
  head.className = 'message-head';
  const name = document.createElement('strong');
  name.textContent = sender;
  const time = document.createElement('time');
  time.dateTime = new Date(timestamp).toISOString();
  time.textContent = new Intl.DateTimeFormat('pt-BR', { hour: '2-digit', minute: '2-digit' }).format(timestamp);
  const body = document.createElement('p');
  body.textContent = text;
  head.append(name, time);
  item.append(head, body);
  els.messages.append(item);
  els.messages.scrollTop = els.messages.scrollHeight;
}

function bindEvents(activeRoom) {
  activeRoom
    .on(RoomEvent.TrackSubscribed, (track, publication, participant) => {
      if (track.kind === Track.Kind.Video
          && (publication.source === Track.Source.ScreenShare || publication.source === Track.Source.Camera)) {
        addTile(participant, track, publication.source);
      } else if (track.kind === Track.Kind.Audio && publication.source === Track.Source.ScreenShareAudio) {
        attachAudio(track);
      }
    })
    .on(RoomEvent.TrackUnsubscribed, (track, publication, participant) => {
      if (publication.source === Track.Source.ScreenShare || publication.source === Track.Source.Camera) {
        removeTile(participant, publication.source);
      } else if (publication.source === Track.Source.ScreenShareAudio) {
        track.detach().forEach((element) => element.remove());
        audioTracks.delete(track);
        els.enableAudio.hidden = audioTracks.size === 0;
      }
    })
    .on(RoomEvent.ParticipantConnected, updateCounts)
    .on(RoomEvent.ParticipantDisconnected, updateCounts)
    .on(RoomEvent.DataReceived, (payload, participant, _kind, topic) => {
      if (topic !== CHAT_TOPIC) return;
      try {
        const message = JSON.parse(new TextDecoder().decode(payload));
        if (message.type !== 'chat' || typeof message.text !== 'string') return;
        const text = message.text.trim().slice(0, 400);
        if (text) appendMessage(participant?.name || participant?.identity || 'Participante', text);
      } catch (_) { /* ignora dados que não sejam mensagens do chat */ }
    })
    .on(RoomEvent.Reconnecting, () => { els.status.textContent = 'Reconectando…'; })
    .on(RoomEvent.Reconnected, () => { els.status.textContent = 'Conectado'; notify('Conexão restabelecida.'); })
    .on(RoomEvent.Disconnected, () => {
      if (!manualLeave) notify('A conexão com a sala foi encerrada.');
      resetRoom();
    });
}

async function join(event) {
  event.preventDefault();
  showError('');
  const name = cleanName(els.name.value);
  const roomName = String(els.roomInput.value || '').replace(/\s+/g, ' ').trim();
  const accessCode = els.code.value;

  if (!name) return showError('Digite seu nome para entrar.');
  if (!ROOM_RE.test(roomName)) return showError('O nome da sala pode ter letras, números, espaço, - e _ (até 64 caracteres).');
  if (!accessCode) return showError('Digite o código de acesso do servidor.');

  els.join.disabled = true;
  els.join.textContent = 'Conectando…';
  try {
    const identityPrefix = name.replace(/[^\p{L}\p{N}_-]/gu, '').slice(0, 24) || 'viewer';
    const identity = `${identityPrefix}-${Math.random().toString(36).slice(2, 8)}`;
    const response = await fetch('/token', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ room: roomName, identity, name, accessCode, role: 'viewer' }),
    });
    const data = await response.json().catch(() => null);
    if (response.status === 401) throw new Error('Código de acesso incorreto.');
    if (response.status === 429) throw new Error('Muitas tentativas. Espere um minuto e tente de novo.');
    if (!response.ok) throw new Error(data?.error || `O servidor respondeu com erro ${response.status}.`);
    if (!data?.url || !data?.token) throw new Error('O servidor retornou uma resposta inesperada.');

    const nextRoom = new Room({ adaptiveStream: true, dynacast: true });
    bindEvents(nextRoom);
    // Sem TLS o servidor está na rede local ou na VPN: dispensa perguntar o
    // próprio endereço a um serviço de fora.
    await nextRoom.connect(data.url, data.token, data.url.startsWith('ws:') ? { rtcConfig: { iceServers: [] } } : {});
    room = nextRoom;
    manualLeave = false;
    els.roomName.textContent = roomName;
    els.messages.replaceChildren();
    els.status.textContent = 'Conectado';
    document.body.dataset.activeTab = 'screen';
    document.querySelectorAll('[data-tab]').forEach((tab) => tab.setAttribute('aria-selected', String(tab.dataset.tab === 'screen')));
    try {
      await nextRoom.startAudio();
      if (audioTracks.size) {
        await Promise.all([...els.audio.querySelectorAll('audio')].map((audio) => audio.play()));
        els.enableAudio.hidden = true;
      }
    } catch (_) { /* o botão de áudio permite ativar depois */ }
    setRoomVisible(true);
    updateCounts();
    try {
      localStorage.setItem('getscreenshare.mobile.name', name);
      localStorage.setItem('getscreenshare.mobile.room', roomName);
    } catch (_) { /* armazenamento opcional */ }
  } catch (error) {
    showError(error.message || 'Não foi possível entrar na sala. Confira a conexão e tente de novo.');
  } finally {
    els.join.disabled = false;
    els.join.textContent = 'Entrar para assistir';
  }
}

function resetRoom() {
  room = null;
  tiles.forEach(({ track, tile }) => { track.detach().forEach((element) => element.remove()); tile.remove(); });
  tiles.clear();
  audioTracks.forEach((track) => track.detach().forEach((element) => element.remove()));
  audioTracks.clear();
  els.audio.replaceChildren();
  els.enableAudio.hidden = true;
  els.messages.replaceChildren();
  els.status.textContent = 'Desconectado';
  updateCounts();
  setRoomVisible(false);
}

async function leave() {
  manualLeave = true;
  const activeRoom = room;
  room = null;
  if (activeRoom) await activeRoom.disconnect();
  resetRoom();
  showError('');
}

async function sendMessage(event) {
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
      appendMessage(activeRoom.localParticipant.name || activeRoom.localParticipant.identity, text);
      els.chatInput.value = '';
    }
  } catch (_) {
    notify('Não foi possível enviar a mensagem. Tente novamente.');
  } finally {
    els.chatSend.disabled = false;
  }
}

els.form.addEventListener('submit', join);
els.leave.addEventListener('click', leave);
els.chatForm.addEventListener('submit', sendMessage);
els.enableAudio.addEventListener('click', async () => {
  try {
    if (room) await room.startAudio();
    await Promise.all([...els.audio.querySelectorAll('audio')].map((audio) => audio.play()));
    els.enableAudio.hidden = true;
  } catch (_) { notify('O navegador ainda não liberou o áudio. Toque novamente.'); }
});

document.querySelectorAll('[data-tab]').forEach((tab) => {
  tab.addEventListener('click', () => {
    document.body.dataset.activeTab = tab.dataset.tab;
    document.querySelectorAll('[data-tab]').forEach((item) => item.setAttribute('aria-selected', String(item === tab)));
  });
});

try {
  els.name.value = localStorage.getItem('getscreenshare.mobile.name') || '';
  els.roomInput.value = localStorage.getItem('getscreenshare.mobile.room') || '';
} catch (_) { /* armazenamento opcional */ }

// O convite traz a sala e o código depois do #, que o navegador não envia.
const invite = new URLSearchParams(location.hash.slice(1));
if (invite.get('sala')) els.roomInput.value = invite.get('sala').slice(0, 64);
if (invite.get('codigo')) els.code.value = invite.get('codigo');

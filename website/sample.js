// Adapter for the desktop overlay. All transcripts, timings and credits are examples.
const previewStorage = new Map();
previewStorage.getItem = previewStorage.get;
previewStorage.setItem = previewStorage.set;
// The website shows the overlay on a dark stage, so it starts dark whatever the visitor's system uses.
previewStorage.set('theme', new URLSearchParams(location.search).get('theme') ?? 'dark');

(() => {
  const dialogue = [
    ['你那边天黑了吗？', 'Is it dark where you are?', 334],
    ['还没，太阳刚要落山。', 'Almost. The sun’s just setting.', 317],
    ['等一下，给你看看。', 'Wait, let me show you.', 349],
    ['哇，天空是粉色的！', 'Wow, the sky is pink!', 292],
    ['像我们第一次见面那天。', 'Just like the day we met.', 325],
    ['你还记得啊？', 'You still remember?', 308],
    ['当然记得。', 'Of course I do.', 340]
  ];
  let listener;
  let reverse = false;
  let timer;
  let step = 0;
  const send = (type, data) => listener({payload: {type, ...data}});
  const notify = action => parent.postMessage({preview: action}, '*');
  // The page draws incoming speech and outgoing translation, so it is told which one is happening.
  let phase = 'rest';
  const speakers = [0, 1, 1, 0, 1, 0, 1];
  const enter = next => {
    if (next === phase) return;
    phase = next;
    parent.postMessage({preview: 'phase', phase, speaker: speakers[Math.floor(step / 40)]}, '*');
  };

  function line(id) {
    const [zh, en, first_token_ms] = dialogue[id];
    return {id, zh: reverse ? en : zh, en: reverse ? zh : en, first_token_ms, provider: 'cerebras'};
  }

  function commit(item) {
    send('partial', {text: ''});
    send('committed', item);
    send('speaker', {id: item.id, speaker: 'speaker_' + speakers[item.id]});
  }

  function stop() {
    clearInterval(timer);
    timer = undefined;
    enter('rest');
    send('status', {running: false, detail: 'stopped'});
    notify(step === dialogue.length * 40 ? 'ended' : 'paused');
  }

  function tick() {
    const item = line(Math.floor(step / 40));
    const frame = step % 40;
    enter(frame < 24 ? 'speaking' : frame >= 28 && frame < 38 ? 'translating' : 'rest');
    if (frame < 24) {
      send('partial', {text: item.zh.slice(0, Math.ceil(item.zh.length * (frame + 1) / 24))});
      send('draft', {text: item.en.slice(0, Math.floor(item.en.length * frame / 27))});
    } else if (frame === 24) {
      commit(item);
    } else if (frame >= 28 && frame < 38) {
      const end = n => Math.floor(n * item.en.length / 10);
      send('delta', {id: item.id, text: item.en.slice(end(frame - 28), end(frame - 27))});
    } else if (frame === 38) {
      send('translated', item);
    }
    step++;
    if (step === dialogue.length * 40) stop();
  }

  function reset() {
    document.getElementById('clear').click();
    send('partial', {text: ''});
    step = 0;
  }

  function start() {
    if (timer) return;
    if (step === dialogue.length * 40) reset();
    send('status', {running: true, detail: 'listening'});
    timer = setInterval(tick, 100);
    notify('playing');
  }

  window.__TAURI__ = {
    event: {listen: (_, callback) => { listener = callback; }},
    core: {invoke: async command => {
      if (command === 'is_running') return false;
      if (command === 'start') start();
      if (command === 'stop') stop();
    }},
    window: {getCurrentWindow: () => ({close() { stop(); notify('closed'); }})}
  };

  addEventListener('message', event => {
    if (event.source !== parent) return;
    switch (event.data?.command) {
      case 'start': start(); break;
      case 'pause': stop(); break;
      case 'mode': window.setMode?.(event.data.mode); break;
      case 'theme': window.setTheme?.(event.data.theme); break;
      case 'reverse':
      case 'replay':
        reverse = event.data.reverse;
        // The current overlay names the source language on a button, the proposed one in its header.
        Object.assign(document.getElementById('zh') ?? {}, reverse ? {title: 'Show English', textContent: 'En'} : {title: 'Show Chinese', textContent: '中'});
        window.setDirection?.(reverse);
        stop();
        reset();
        start();
        break;
    }
  });

  // ?state=… freezes the overlay in one situation, for the design page's gallery.
  const healthy = {credits: {limit: 39182, used: 3079}, minutes_left: 1094,
    providers: [{name: 'cerebras'}, {name: 'groq'}], warnings: []};
  const fill = count => {
    for (let i = 0; i < count; i++) {
      commit(line(i));
      send('translated', line(i));
    }
    step = count * 40;
  };
  const listening = () => send('status', {running: true, detail: 'listening'});
  const scenes = {
    idle: () => send('health', healthy),
    listening: () => {
      send('health', healthy);
      fill(2);
      listening();
      send('partial', {text: '等一下，给你'});
      send('draft', {text: 'Wait, let me'});
    },
    limited: () => {
      send('health', {...healthy, providers: [{name: 'cerebras', cooldown_secs: 40}, {name: 'groq'}],
        warnings: [{level: 'warn', text: 'cerebras rate-limited for 40s — using groq'}]});
      fill(3);
      listening();
    },
    low: () => {
      send('health', {...healthy, credits: {limit: 39182, used: 38000}, minutes_left: 35,
        warnings: [{level: 'warn', text: 'ElevenLabs: 1,182 credits left (~35 min)'}]});
      fill(3);
      listening();
    },
    plain: () => {
      send('health', healthy);
      fill(4);
      window.setSource?.(false);
    },
    caption: () => {
      send('health', healthy);
      fill(4);
      window.setMode?.('caption');
    }
  };

  addEventListener('DOMContentLoaded', () => {
    const scene = scenes[new URLSearchParams(location.search).get('state')];
    if (scene) {
      scene();
    } else {
      send('health', healthy);
      fill(4);
    }
    document.getElementById('clear').addEventListener('click', () => {
      // Discard the rest of any in-flight row when clearing mid-stream.
      if (step % 40 > 24) step += 40 - step % 40;
      if (step === dialogue.length * 40) stop();
    });
    notify('ready');
  });
})();

'use strict';

// Homepage only. Helpers, navigation and the demo stage are in site.js.

// The headline names the two languages, so it turns around with the demo.
function roll(element, text) {
  if (reduced.matches) {
    element.textContent = text;
    return;
  }
  const leave = element.animate(
    [{opacity: 1, transform: 'none', filter: 'blur(0)'}, {opacity: 0, transform: 'translateY(-.28em)', filter: 'blur(5px)'}],
    {duration: 170, easing: 'ease-in', fill: 'forwards'}
  );
  leave.finished.then(() => {
    element.textContent = text;
    leave.cancel();
    element.animate(
      [{opacity: 0, transform: 'translateY(.28em)', filter: 'blur(5px)'}, {opacity: 1, transform: 'none', filter: 'blur(0)'}],
      {duration: 460, easing: EASE}
    );
  });
}

document.addEventListener('direction', ({detail: reverse}) => {
  roll($('[data-role=source]'), reverse ? 'English' : 'Chinese');
  roll($('[data-role=target]'), reverse ? 'Chinese' : 'English');
});

// ---- glyph wave: speech arrives as one language and leaves as the other ----
// The sample dialogue, drawn in rows on both sides of the window. It moves only while the demo plays.
{
  const canvas = $('.wave');
  const ctx = canvas.getContext('2d');
  const stage = canvas.parentElement;
  const CHINESE = '哇，天空是粉色的！像我们第一次见面那天。你还记得啊？当然记得。你那边天黑了吗？还没，太阳刚要落山。等一下，给你看看。';
  const ENGLISH = 'Wow, the sky is pink! Just like the day we met. You still remember? Of course I do. Is it dark where you are? Almost. The sun’s just setting. Wait, let me show you. ';
  const CELL_H = 20;
  const GAP = 24;
  const IDLE = .12;
  let ratio = 0;
  let width = 0;
  let height = 0;
  let atlases = [];
  let playing = false;
  let phase = 'rest';
  let reverse = false;
  let visible = true;
  let incoming = 0;
  let outgoing = 0;
  let time = 0;
  let last = 0;
  let frame = 0;

  // One sprite per character, drawn once, then stamped with drawImage on every frame.
  function atlas(text, font, cell) {
    const glyphs = [...new Set(text)];
    const sheet = document.createElement('canvas');
    sheet.width = glyphs.length * cell * ratio;
    sheet.height = CELL_H * ratio;
    const pen = sheet.getContext('2d');
    pen.scale(ratio, ratio);
    pen.font = font;
    pen.textAlign = 'center';
    pen.textBaseline = 'middle';
    pen.fillStyle = '#f2f3ee';
    glyphs.forEach((glyph, index) => pen.fillText(glyph, index * cell + cell / 2, CELL_H / 2 + 1));
    return {sheet, cell, line: [...text].map(glyph => glyphs.indexOf(glyph))};
  }

  function build() {
    atlases = [
      atlas(CHINESE, '500 13px "PingFang SC","Microsoft YaHei","Noto Sans SC",sans-serif', 17),
      atlas(ENGLISH, '500 12.5px "Geist Mono",ui-monospace,Menlo,monospace', 9)
    ];
  }

  // Rows centre on the window, wherever it has been dragged, and fill the space beside it.
  function side(origin, span, direction, level, {sheet, cell, line}, top, rows) {
    if (span <= 0) return;
    const count = Math.ceil(span / cell);
    const middle = (rows - 1) / 2;
    for (let column = 0; column < count; column++) {
      const x = direction < 0 ? origin - (column + 1) * cell : origin + column * cell;
      const centre = x + cell / 2;
      const near = 1 - Math.min(1, (column * cell) / span);
      // Two slow sines read as syllables and breath. Both sides travel left to right.
      const syllable = .55 + .45 * Math.sin(centre * .024 - time * 2.6);
      const breath = .6 + .4 * Math.sin(centre * .0071 - time * .95 + direction);
      const reach = level * syllable * breath * middle * (.3 + .7 * near);
      const fade = Math.pow(near, 1.15);
      for (let row = 0; row < rows; row++) {
        const distance = Math.abs(row - middle);
        const lit = clamp(reach - distance + 1, 0, 1);
        if (!lit) continue;
        const falloff = distance ? .3 * (1 - distance / (middle + 1)) : .16 + .3 * level;
        const pick = line[(((row * 23 + direction * column) % line.length) + line.length) % line.length];
        ctx.globalAlpha = lit * falloff * fade;
        ctx.drawImage(sheet, pick * cell * ratio, 0, cell * ratio, CELL_H * ratio, x, top + row * CELL_H, cell, CELL_H);
      }
    }
  }

  function draw() {
    ctx.clearRect(0, 0, width, height);
    if (!width || !atlases.length) return;
    const box = float.getBoundingClientRect();
    const area = stage.getBoundingClientRect();
    const left = box.left - area.left;
    const right = box.right - area.left;
    const centre = box.top - area.top + box.height / 2;
    let rows = Math.floor(Math.min(height, box.height + 80) / CELL_H);
    if (rows % 2 === 0) rows--;
    const top = centre - (rows * CELL_H) / 2;
    side(left - GAP, left - GAP, -1, incoming, atlases[+reverse], top, rows);
    side(right + GAP, width - right - GAP, 1, outgoing, atlases[+!reverse], top, rows);
    ctx.globalAlpha = 1;
  }

  function step(now) {
    const delta = Math.min(now - last, 64) / 1000;
    last = now;
    const ease = 1 - Math.exp(-delta * 5);
    incoming += ((playing ? (phase === 'speaking' ? 1 : IDLE) : 0) - incoming) * ease;
    outgoing += ((playing ? (phase === 'translating' ? 1 : IDLE) : 0) - outgoing) * ease;
    time += delta * Math.max(incoming, outgoing);
    draw();
    const settled = !playing && incoming < .004 && outgoing < .004;
    frame = settled || !visible ? 0 : requestAnimationFrame(step);
  }

  function wake() {
    if (frame || !visible || !width) return;
    if (reduced.matches) {
      draw();
      return;
    }
    last = performance.now();
    frame = requestAnimationFrame(step);
  }

  function resize() {
    const next = Math.min(devicePixelRatio || 1, 2);
    width = canvas.clientWidth;
    height = canvas.clientHeight;
    canvas.width = width * next;
    canvas.height = height * next;
    ctx.setTransform(next, 0, 0, next, 0, 0);
    if (next !== ratio) {
      ratio = next;
      build();
    }
    draw();
  }

  new ResizeObserver(resize).observe(stage);
  new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    wake();
  }).observe(canvas);
  document.fonts.load('500 12.5px "Geist Mono"').then(() => {
    if (!ratio) return;
    build();
    draw();
  });
  // The window moves when it is dragged or changes shape, so the wave redraws while it does.
  new ResizeObserver(() => frame || draw()).observe(float);
  float.addEventListener('transitionend', () => frame || draw());

  document.addEventListener('demo', ({detail}) => {
    if (detail.preview === 'phase') phase = detail.phase;
    else if (detail.preview === 'drag') requestAnimationFrame(() => frame || draw());
    else if (['playing', 'paused', 'ended', 'closed', 'ready'].includes(detail.preview)) {
      playing = detail.preview === 'playing';
      if (!playing) phase = 'rest';
    }
    wake();
  });
  document.addEventListener('direction', ({detail}) => {
    reverse = detail;
    draw();
  });
}

// ---- feature cards: small scripted replays of the overlay ----
// Each replay ends on the markup already in the page, so the cards read complete without motion.
function replay(name, script) {
  const mini = $(`[data-demo=${name}]`);
  const row = $('[data-live]', mini);
  const parts = {mini, row, source: $('.src', row), meta: $('[data-ms]', row), target: $('[data-en]', row)};
  const final = {source: parts.source.textContent, meta: parts.meta.textContent, target: parts.target.textContent};
  let run = 0;
  const start = async () => {
    const mine = ++run;
    const alive = () => mine === run;
    await script(parts, final, async ms => { await sleep(ms); return alive(); });
  };
  $('.again', mini).onclick = start;
  if (!reduced.matches) whenSeen(mini, start, '0px 0px -30% 0px');
}

async function stream(element, text, wait) {
  element.textContent = '';
  for (const word of text.split(' ')) {
    element.textContent += (element.textContent ? ' ' : '') + word;
    if (!await wait(75)) return false;
  }
  return true;
}

// Like the app: listening bars and a grey draft while they speak, then the final line in its place.
replay('draft', async ({row, source, meta, target}, final, wait) => {
  const drafts = ['Like', 'Like the first', 'Like the first time we', 'Like the first time we met that day'];
  row.classList.add('drafting');
  source.textContent = target.textContent = meta.textContent = '';
  if (!await wait(350)) return;
  for (let index = 0; index < final.source.length; index++) {
    source.textContent = final.source.slice(0, index + 1);
    if (index % 3 === 2) target.textContent = drafts[(index - 2) / 3];
    if (!await wait(95)) return;
  }
  target.textContent = drafts.at(-1);
  if (!await wait(480)) return;
  row.classList.remove('drafting');
  if (!await stream(target, final.target, wait)) return;
  meta.textContent = final.meta;
});

// The first provider is rate limited, so the line goes to the next one and the footer says so.
replay('failover', async ({mini, meta, target}, final, wait) => {
  const first = $('[data-provider=cerebras]', mini);
  const warn = $('[data-warn]', mini);
  const latency = $('[data-lat]', mini);
  const limited = state => {
    first.classList.toggle('cooling', state);
    warn.classList.toggle('quiet', !state);
  };
  limited(false);
  latency.textContent = '349 ms';
  target.textContent = '';
  meta.textContent = '';
  if (!await wait(900)) return;
  limited(true);
  if (!await wait(260)) return;
  if (!await stream(target, final.target, wait)) return;
  meta.textContent = final.meta;
  latency.textContent = '155 ms';
});

// The settings menu in the second card is live: text size and the original line.
{
  const mini = $('[data-demo=controls]');
  const menu = $('.mini-menu', mini);
  const more = $('.more', mini);
  const sizes = $$('[data-size]', mini);
  const SCALES = [.85, 1, 1.15, 1.3];
  let index = 1;
  more.onclick = () => more.setAttribute('aria-expanded', menu.classList.toggle('open'));
  menu.onclick = event => {
    const button = event.target.closest('button');
    if (!button) return;
    if (button.dataset.size) {
      index = clamp(index + +button.dataset.size, 0, SCALES.length - 1);
      mini.style.setProperty('--scale', SCALES[index]);
      $('output', menu).textContent = Math.round(SCALES[index] * 100) + '%';
      sizes[0].disabled = index === 0;
      sizes[1].disabled = index === SCALES.length - 1;
    } else {
      const shown = !mini.classList.toggle('no-source');
      button.setAttribute('aria-checked', shown);
    }
  };
}

// ---- speed: the wait, in real time ----
{
  const run = $('.run');
  const clock = $('#clock');
  const bars = $$('.track li', run);
  const spans = bars.map(bar => +bar.style.getPropertyValue('--span'));
  const total = spans.reduce((sum, span) => sum + span, 0);
  let current = 0;

  function show(elapsed) {
    clock.textContent = Math.round(elapsed);
    let before = 0;
    bars.forEach((bar, index) => {
      bar.style.setProperty('--p', clamp((elapsed - before) / spans[index], 0, 1));
      before += spans[index];
    });
  }

  async function start() {
    const mine = ++current;
    run.classList.add('armed');
    show(0);
    await sleep(450);
    if (mine !== current) return;
    const began = performance.now();
    const tick = now => {
      if (mine !== current) return;
      const elapsed = Math.min(now - began, total);
      show(elapsed);
      if (elapsed < total) requestAnimationFrame(tick);
      else run.classList.remove('armed');
    };
    requestAnimationFrame(tick);
  }

  $('#rerun').onclick = start;
  if (!reduced.matches) whenSeen(run, start, '0px 0px -35% 0px');
}

// ---- questions: one open at a time ----
$$('.qa button').forEach(button => {
  button.onclick = () => {
    const item = button.closest('.qa');
    const opening = !item.classList.contains('open');
    $$('.qa.open').forEach(other => {
      other.classList.remove('open');
      $('button', other).setAttribute('aria-expanded', false);
    });
    item.classList.toggle('open', opening);
    button.setAttribute('aria-expanded', opening);
  };
});

// ---- setup commands ----
{
  const copy = $('#copy');
  let reset;
  copy.onclick = async () => {
    const text = $('#commands').textContent.replace(/\s+#.*$/gm, '');
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      const area = Object.assign(document.createElement('textarea'), {value: text});
      document.body.append(area);
      area.select();
      document.execCommand('copy');
      area.remove();
    }
    $('span', copy).textContent = 'Copied';
    $('use', copy).setAttribute('href', '#i-check');
    clearTimeout(reset);
    reset = setTimeout(() => {
      $('span', copy).textContent = 'Copy';
      $('use', copy).setAttribute('href', '#i-copy');
    }, 1600);
  };
}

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

// ---- feature cards: small scripted replays of the overlay ----
// Each replay ends on the markup already in the page, so the cards read complete without motion.
function replay(name, script) {
  const mini = $(`[data-demo=${name}]`);
  const row = $('[data-live]', mini);
  const parts = {mini, row, source: $('.mini-meta span', row), meta: $('[data-ms]', row), target: $('[data-en]', row)};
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

replay('failover', async ({mini, meta, target}, final, wait) => {
  const first = $('[data-provider=cerebras]', mini);
  const limited = state => {
    first.className = state ? 'prov cooling' : 'prov up';
    $('use', first).setAttribute('href', state ? '#i-wait' : '#i-ok');
    $('span', first).textContent = state ? 'cerebras, rate limited' : 'cerebras';
  };
  limited(false);
  target.textContent = '';
  meta.textContent = 'cerebras';
  if (!await wait(900)) return;
  limited(true);
  meta.textContent = 'groq';
  if (!await wait(260)) return;
  if (!await stream(target, final.target, wait)) return;
  meta.textContent = final.meta;
});

// The window controls in the second card are live: text size and the original line.
{
  const mini = $('[data-demo=controls]');
  const sizes = $$('[data-size]', mini);
  let scale = 1;
  mini.onclick = event => {
    const button = event.target.closest('button');
    if (!button) return;
    if (button.dataset.size) {
      scale = clamp(Math.round((scale + .1 * button.dataset.size) * 10) / 10, .8, 1.3);
      mini.style.setProperty('--scale', scale);
      sizes[0].disabled = scale === .8;
      sizes[1].disabled = scale === 1.3;
    } else {
      const shown = !mini.classList.toggle('no-source');
      button.classList.toggle('on', shown);
      button.setAttribute('aria-pressed', shown);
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

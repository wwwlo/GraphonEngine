/* Тесты прототипа scatter-biomes-age.html (headless, без браузера).
 * Стаббим DOM/Canvas, выполняем встроенный скрипт в vm и прогоняем
 * проверки в его же области видимости.
 * Запуск: node docs/ui-proto/scatter-biomes-age.test.js
 */
'use strict';
const fs = require('fs');
const path = require('path');
const vm = require('vm');

const html = fs.readFileSync(path.join(__dirname, 'scatter-biomes-age.html'), 'utf8');
const script = html.split('<script>')[1].split('</script>')[0];

/* ---------- стабы DOM ---------- */
function makeCtx2d() {
  return {
    fillStyle: '', strokeStyle: '', globalAlpha: 1, lineWidth: 1,
    fillRect() {}, strokeRect() {}, clearRect() {}, beginPath() {}, arc() {},
    fill() {}, stroke() {}, moveTo() {}, lineTo() {}, drawImage() {}, putImageData() {},
    getImageData(x, y, w, h) {
      w = Math.max(1, w | 0); h = Math.max(1, h | 0);
      return { data: new Uint8ClampedArray(w * h * 4), width: w, height: h };
    },
    createImageData(w, h) {
      w = Math.max(1, w | 0); h = Math.max(1, h | 0);
      return { data: new Uint8ClampedArray(w * h * 4), width: w, height: h };
    },
  };
}
function makeEl() {
  const e = {
    style: {}, dataset: {}, value: '', checked: false, innerHTML: '', textContent: '',
    width: 800, height: 600,
    classList: { add() {}, remove() {}, contains: () => false },
    addEventListener() {}, removeEventListener() {}, appendChild() {}, setAttribute() {},
    focus() {}, click() {}, select() {}, remove() {}, matches: () => false,
    getBoundingClientRect: () => ({ width: e.width, height: e.height, left: 0, top: 0 }),
    getContext: () => makeCtx2d(),
  };
  return e;
}
const byId = new Map();
const documentStub = {
  getElementById(id) { if (!byId.has(id)) byId.set(id, makeEl()); return byId.get(id); },
  querySelectorAll() { return []; },
  createElement() { return makeEl(); },
  addEventListener() {}, body: makeEl(),
};
const sandbox = {
  document: documentStub,
  console,
  performance: { now: () => Date.now() },
  addEventListener() {}, removeEventListener() {},
  requestAnimationFrame() { return 0; }, cancelAnimationFrame() {},
  setInterval, clearInterval, setTimeout, clearTimeout,
  prompt: () => null, confirm: () => true, alert() {},
  URL: { createObjectURL: () => 'blob:x', revokeObjectURL() {} },
  Blob: class {}, FileReader: class { readAsText() {} },
};
vm.createContext(sandbox);

/* ---------- сами тесты (выполняются в области видимости скрипта) ---------- */
const tests = `
;(function(){
  let pass = 0, fail = 0;
  const logs = [];
  function ok(cond, msg) { if (cond) pass++; else { fail++; logs.push('FAIL: ' + msg); } }
  function eq(a, b, msg) {
    const sa = JSON.stringify(a), sb = JSON.stringify(b);
    if (sa === sb) pass++; else { fail++; logs.push('FAIL: ' + msg + ' | got ' + sa + ' want ' + sb); }
  }
  const origSeed = SEED, origTime = timeNow;
  const L0 = BIOMES[0].layers[0];

  // 1. ГПСЧ мазка детерминирован
  const a = makeRng(3), b = makeRng(3), c = makeRng(4);
  const sa = [a(), a(), a()], sb = [b(), b(), b()], sc = [c(), c(), c()];
  eq(sa, sb, 'makeRng(3) воспроизводит поток');
  ok(JSON.stringify(sa) !== JSON.stringify(sc), 'makeRng(4) даёт другой поток');

  // 2. parseSeed: числа и строки
  eq(parseSeed('123'), 123, 'parseSeed число');
  eq(parseSeed('берёза'), parseSeed('берёза'), 'parseSeed строка стабилен');
  ok(parseSeed('берёза') !== parseSeed('дуб'), 'разные строки -> разные семена');

  // 3. Веса видов: нулевой вес не выбирается
  const savedW = L0.species.map(sp => sp.weight);
  L0.species.forEach((sp, i) => sp.weight = i === 0 ? 1 : 0);
  let allFirst = true;
  for (let i = 0; i < 30; i++) if (pickSpeciesOf(L0) !== L0.species[0]) allFirst = false;
  ok(allFirst, 'вид с весом 1 при остальных 0 выбирается всегда');
  L0.species.forEach((sp, i) => sp.weight = savedW[i]);

  // 4. Распределение стадий ~ длительность × вес (Берёза: взрослая доминирует)
  const birch = L0.species[0];
  const cnt = {};
  for (let i = 0; i < 3000; i++) { const m = pickStage(birch); cnt[m.mesh] = (cnt[m.mesh] || 0) + 1; }
  ok(cnt['взрослая'] > cnt['молодая'] && cnt['молодая'] > cnt['росток'],
     'стадии распределяются по длительности×весу, got ' + JSON.stringify(cnt));

  // 5. Пересев: то же семя + те же мазки = та же посадка
  SEED = 777; timeNow = 0; reproTick = 0;
  actions = [{ type: 'stroke', pts: [[400, 300]] }, { type: 'fill' }];
  replayAll();
  const s1 = instances.map(p => [p.x, p.y, timeNow - p.birth, p.label]);
  ok(s1.length > 50, 'сцена посажена, инстансов > 50, got ' + s1.length);
  replayAll();
  const s2 = instances.map(p => [p.x, p.y, timeNow - p.birth, p.label]);
  eq(s1, s2, 'replayAll побитово воспроизводит посадку');

  // 6. Другое семя -> другая посадка
  SEED = 1; replayAll(); const t1 = instances.map(p => p.x + ':' + p.y + ':' + p.label).join('|');
  SEED = 2; replayAll(); const t2 = instances.map(p => p.x + ':' + p.y + ':' + p.label).join('|');
  ok(t1 !== t2, 'семена 1 и 2 дают разные посадки');

  // 7. Множитель возраста: константный 3/3 старит всё; профиль 3/0.1 старит центр, молодит край
  const B = layer().brush;
  const saved = { ac: B.ageCenter, ae: B.ageEdge, dy: B.dwellYears };
  const ringMean = (r0, r1) => {
    let s = 0, n = 0;
    for (const p of instances) {
      const d = Math.hypot(p.x - 400, p.y - 300);
      if (d >= r0 && d < r1) { s += timeNow - p.birth; n++; }
    }
    return n ? s / n : 0;
  };
  SEED = 42; timeNow = 0; actions = [{ type: 'fill' }];
  B.ageCenter = 1; B.ageEdge = 1; B.dwellYears = 0;
  dwell.fill(0);
  replayAll();
  const mean1 = instances.reduce((s, p) => s + (timeNow - p.birth), 0) / instances.length;
  const innerA = ringMean(0, 150), outerA = ringMean(250, 9999);
  B.ageCenter = 3; B.ageEdge = 3;
  replayAll();
  const mean2 = instances.reduce((s, p) => s + (timeNow - p.birth), 0) / instances.length;
  ok(mean2 > mean1 * 1.5, 'константный множитель 3/3 старит посадку: ' + mean1.toFixed(1) + ' -> ' + mean2.toFixed(1));
  B.ageCenter = 3; B.ageEdge = 0.1;
  replayAll();
  const ages = instances.map(p => timeNow - p.birth);
  const innerB = ringMean(0, 150), outerB = ringMean(250, 9999);
  ok(innerB > outerB + 10, 'профиль 3/0.1: центр старше края: ' + innerB.toFixed(1) + ' vs ' + outerB.toFixed(1));
  ok(innerB > innerA * 1.5, 'центр состарился относительно базы: ' + innerA.toFixed(1) + ' -> ' + innerB.toFixed(1));
  ok(outerB < outerA + 5, 'край омолодился относительно базы: ' + outerA.toFixed(1) + ' -> ' + outerB.toFixed(1));
  ok(Math.max(...ages) <= Math.max(...L0.species.map(sp => lifeOf(sp.stages))),
     'возраст клампится по life вида');
  B.ageCenter = saved.ac; B.ageEdge = saved.ae; B.dwellYears = saved.dy;

  // 8. Прогрев кисти: +лет за полный прогрев
  SEED = 9; timeNow = 0; actions = [{ type: 'stroke', pts: [[400, 300]] }];
  B.ageCenter = 1; B.ageEdge = 1; B.dwellYears = 50;
  dwell.fill(0);
  replayAll();
  const meanNo = instances.reduce((s, p) => s + (timeNow - p.birth), 0) / instances.length;
  dwell.fill(0);
  for (let yy = 260; yy <= 340; yy++) for (let xx = 340; xx <= 460; xx++) dwell[yy * 800 + xx] = 1;
  replayAll();
  const agesD = instances.map(p => timeNow - p.birth);
  const meanYes = agesD.reduce((s, v) => s + v, 0) / agesD.length;
  ok(meanYes > meanNo + 20, 'прогрев добавляет возраст: ' + meanNo.toFixed(1) + ' -> ' + meanYes.toFixed(1));
  ok(Math.max(...agesD) >= 45, 'полный прогрев ≈ +50 лет, max ' + Math.max(...agesD));
  B.dwellYears = saved.dy; dwell.fill(0);

  // 9. Размножение: плодовитость 1/год рождает потомка рядом
  timeNow = 100;
  const sp = L0.species[0];
  const savedF = sp.fertility;
  sp.fertility = 1;
  instances = [{ x: 400, y: 300, sp, birth: timeNow - 20, jf: 1, layerRef: L0, label: 't', child: false }];
  actions = [];
  reproduceStep(1);
  const kids = instances.filter(p => p.child);
  ok(kids.length >= 1, 'потомок появился');
  if (kids.length) {
    eq(kids[0].birth, timeNow, 'потомок родился в текущем году');
    ok(kids[0].sp === sp, 'потомок наследует вид');
    const d = Math.hypot(kids[0].x - 400, kids[0].y - 300);
    ok(d <= (sp.spread ?? 60) * 2 + 6, 'потомок в радиусе разброса, d=' + d.toFixed(1));
  }
  sp.fertility = savedF;

  // 10. stageNow: стадии и «дырка» в возрастах
  const tsp = { name: 't', color: '#ffffff', stages: [
    { mesh: 'a', from: 0, to: 5, weight: 1, sMin: 1, sMax: 1 },
    { mesh: 'b', from: 10, to: 15, weight: 1, sMin: 1, sMax: 1 }] };
  const tp = { x: 0, y: 0, sp: tsp, birth: 0, jf: 1, label: 't' };
  timeNow = 3;  eq(stageNow(tp).i, 0, 'возраст 3 -> стадия 0');
  timeNow = 7;  ok(stageNow(tp) === null, 'возраст 7 -> дыра (мёртв)');
  timeNow = 12; eq(stageNow(tp).i, 1, 'возраст 12 -> стадия 1');

  // 11. Undo/redo по мазку
  timeNow = 0; SEED = 5; actions = []; instances = []; rejected = [];
  actions.push({ type: 'stroke', pts: [[400, 300]] });
  snapshot('inst');
  stroke(400, 300);
  const n = instances.length;
  ok(n > 0, 'мазок посадил инстансы');
  undo();
  eq(instances.length, 0, 'undo убрал мазок');
  redo();
  eq(instances.length, n, 'redo вернул мазок');

  // 12. Целостность данных
  eq(BIOMES.length, 10, '10 биомов');
  let dataOk = true, fertilityOk = true;
  for (const b of BIOMES) {
    if (!b.name || !b.color || !b.layers || !b.layers.length) dataOk = false;
    for (const l of b.layers) for (const sp2 of l.species) {
      if (sp2.fertility == null) fertilityOk = false;
      for (const st of sp2.stages) if (st.from > st.to) dataOk = false;
    }
  }
  ok(dataOk, 'структура биомов/слоёв/стадий корректна');
  ok(fertilityOk, 'у всех видов задана плодовитость');
  let jsonOk = true;
  try { JSON.stringify({ version: 5, seed: SEED, biomes: BIOMES, actions }); } catch (e) { jsonOk = false; }
  ok(jsonOk, 'модель сериализуется в JSON');

  SEED = origSeed; timeNow = origTime;
  __results = { pass, fail, logs };
})();
`;

try {
  vm.runInContext(script + tests, sandbox, { timeout: 30000 });
} catch (e) {
  console.error('ОШИБКА ВЫПОЛНЕНИЯ:', e && e.stack || e);
  process.exit(2);
}
const r = sandbox.__results || { pass: 0, fail: 1, logs: ['тесты не выполнились'] };
for (const l of r.logs) console.log(l);
console.log(`Итог: ${r.pass} пройдено, ${r.fail} провалено`);
process.exit(r.fail ? 1 : 0);

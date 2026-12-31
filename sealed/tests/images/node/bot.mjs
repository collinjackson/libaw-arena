import { randomUUID } from 'node:crypto';
import { crc32 } from '@node-rs/crc32';      // compiled code, loaded from the image

if (crc32('123456789') !== 0xcbf43926) throw Error('crc32');
const URL = process.env.BATTLE_LAB_BOT_URL, KEY = process.env.BATTLE_LAB_BOT_KEY;
let x = 2463534242;
const number = n => { x ^= x << 13; x ^= x >>> 17; x ^= x << 5; x >>>= 0; return x % n; };
const call = async (method, path, body) => {
  const r = await fetch(URL + path, { method, headers: { Authorization: `Bearer ${KEY}`, 'Content-Type': 'application/json' }, body: body && JSON.stringify(body) });
  if (!r.ok) throw Error(`${path}: ${r.status} ${await r.text()}`);
  return r.json();
};

async function turn(game) {
  let o = await call('GET', `${game}/observation`);
  const me = o.playerId, lease = await call('POST', `${game}/lease`, { workerId: 'w' }), asked = new Set();
  const options = async (query, a) => (await call('POST', `${game}/options`, { expectedVersion: o.version, query, args: { ...a, cursor: 0 } })).options;
  while (o.battlefield.currentPlayerId === me) {
    let pick;
    for (const u of o.battlefield.units) {
      if (u.ownerId !== me || u.hasActed || asked.has(u.id)) continue;
      asked.add(u.id);
      const l = await options('UNIT', { unitId: u.id });
      if (l.length) { pick = l[number(l.length)]; break; }
    }
    if (!pick && number(4)) {
      const l = await options('PRODUCTION');
      if (l.length) pick = l[number(l.length)];
    }
    o = (await call('POST', `${game}/actions`, { submissionId: randomUUID(), expectedVersion: o.version, workerId: 'w', generation: lease.generation,
      ...(pick ? { optionId: pick.optionId } : { operation: 'END_TURN' }) })).observation;
    if (!pick) return;
  }
}

for (;;) {
  for (const g of (await call('GET', '/games')).games) if (g.phase === 'PLAYING' && g.currentPlayerId === g.playerId) await turn(`/games/${g.gameId}`);
  await new Promise(r => setTimeout(r, 20));
}

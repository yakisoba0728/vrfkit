// Independent, fail-closed policy check used by the producer tests. The
// consumer still validates its own native v1 schema before installation.
import assert from 'node:assert/strict'

export function validate(doc, policy) {
  const limits = policy.limits
  const keys = Object.fromEntries(Object.entries(policy.keys).map(([k, v]) => [k, new Set(v)]))
  const checkKeys = (row, type) => {
    assert(row && typeof row === 'object' && !Array.isArray(row))
    assert(Object.keys(row).every(k => keys[type].has(k)))
  }
  const plain = value => value === null || typeof value === 'boolean' || Number.isFinite(value)
  const vector = v => Array.isArray(v) && v.length === 3 && v.every(Number.isFinite)
  const labels = {
    team: policy.teams, attack: policy.teams, winner: policy.teams, result: policy.results,
    agent: policy.agents, effectAgent: policy.agents, hitRegion: policy.hitRegions,
    site: policy.sites, kind: policy.eventKinds, armorType: policy.armor,
    primary: policy.weapons, sidearm: policy.weapons, weapon: policy.weapons
  }
  const checkRow = (row, type) => {
    checkKeys(row, type)
    for (const [k, v] of Object.entries(row)) {
      if (Object.hasOwn(labels, k)) assert(v === null || labels[k].includes(v))
      else if (k === 'label') assert(v === 'Player ' + row.id)
      else if (k === 'loadouts') assert(Array.isArray(v))
      else if (k === 'at' || k === 'vector') assert(vector(v))
      else if (k === 'extraVectors') assert(Array.isArray(v) && v.every(vector))
      else assert(plain(v))
    }
  }
  checkKeys(doc, 'bundle')
  assert(doc.format === 'vrfview' && doc.version === 1)
  checkKeys(doc.map, 'map')
  assert(policy.maps.some(m => m.name === doc.map.name && m.url === doc.map.url))
  assert(doc.players.length > 0 && doc.players.length <= limits.players)
  doc.players.forEach((p, i) => {
    checkRow(p, 'player')
    assert(p.id === i + 1 && p.label === 'Player ' + p.id)
  })
  assert(doc.rounds.length > 0 && doc.rounds.length <= limits.rounds)
  let loadouts = 0
  for (const r of doc.rounds) {
    checkRow(r, 'round')
    assert(Number.isInteger(r.start) && r.start < r.end)
    for (const item of r.loadouts ?? []) {
      checkRow(item, 'loadout')
      loadouts++
    }
  }
  assert(loadouts <= limits.loadouts)
  let samples = 0
  let gaps = 0
  assert(doc.tracks.length && doc.tracks.length <= doc.players.length)
  let player = 0
  for (const t of doc.tracks) {
    checkKeys(t, 'track')
    assert(Number.isInteger(t.p) && t.p > player && t.p <= doc.players.length)
    player = t.p
    assert(Array.isArray(t.samples) && t.samples.length > 0 && t.samples.length % 6 === 0)
    samples += t.samples.length / 6
    assert(samples <= limits.samples)
    assert(t.samples.every(Number.isFinite))
    for (let i = 0; i < t.samples.length; i += 6) {
      assert(Number.isSafeInteger(t.samples[i]) && (i === 0 || t.samples[i] > t.samples[i - 6]))
    }
    assert((t.cuts?.length ?? 0) < t.samples.length / 6)
    gaps += t.gaps?.length ?? 0
    for (const points of [t.cuts ?? [], t.gaps ?? []]) {
      assert(Array.isArray(points))
      assert(points.every((at, i) => Number.isSafeInteger(at) && at > (i ? points[i - 1] : t.samples[0])))
    }
  }
  assert(gaps <= limits.gaps)
  assert(doc.states.length <= limits.states && doc.events.length <= limits.events)
  for (const type of ['state', 'event']) {
    let last = -1
    for (const obj of doc[type + 's']) {
      checkRow(obj, type)
      assert(Number.isInteger(obj.t) && obj.t >= last)
      last = obj.t
    }
  }
  const p = doc.provenance
  checkKeys(p, 'provenance')
  for (const key of ['source', 'projection', 'redacted', 'sampleHz', 'vrfkitVersion']) {
    assert(p[key] === policy[key])
  }
  assert(p.source === 'vrfkit' && p.redacted === true && p.sampleHz === 12)
  assert(p.build === null || policy.builds.includes(p.build))
  assert(JSON.stringify(p.notes) === JSON.stringify(policy.notes))
  for (const type of ['counts', 'layers', 'diagnostics', 'manifest', 'tables']) {
    checkKeys(p[type], type)
    if (type !== 'diagnostics' && type !== 'manifest') {
      assert(Object.keys(p[type]).length === keys[type].size)
    }
    for (const value of Object.values(p[type])) {
      if (type === 'layers') assert(policy.layerStatuses.includes(value))
      else assert(Number.isSafeInteger(value) && value >= 0)
    }
  }
  assert(p.counts.movement === samples && p.counts.players === doc.players.length)
  assert(p.counts.rounds === doc.rounds.length && p.counts.loadouts === loadouts)
}

// Validate parsed JSON in a disposable consumer. Never echo rejected values.
import assert from 'node:assert/strict'

const integer = n => Number.isSafeInteger(n) && n >= 0
const vector = xyz => Array.isArray(xyz) && xyz.length === 3 && xyz.every(Number.isFinite)

function bounded(array, max, min = 0) {
  assert(Array.isArray(array) && array.length >= min && array.length <= max)
  return array
}

export function validate(doc, policy) {
  const { limits, keys } = policy
  const vocabulary = new Map(Object.entries(keys).map(([kind, words]) => [kind, new Set(words)]))
  function object(value, kind, required = []) {
    assert(value && typeof value === 'object' && !Array.isArray(value))
    assert(Object.keys(value).every(name => vocabulary.get(kind).has(name)))
    assert(required.every(name => Object.hasOwn(value, name)))
  }

  object(doc, 'bundle', keys.bundle)
  assert(doc.format === 'vrfview' && doc.version === 1)
  object(doc.map, 'map', ['name'])
  assert(policy.maps.some(({ name, url }) => doc.map.name === name && doc.map.url === url))
  const p = doc.provenance
  object(p, 'provenance', keys.provenance)
  assert(p.redacted === true && p.sampleHz === 12 && p.source === 'vrfkit' && p.projection === 'native')
  assert(p.vrfkitVersion === policy.vrfkitVersion)
  assert(p.build === null || policy.builds.includes(p.build))
  assert(JSON.stringify(p.notes) === JSON.stringify(policy.notes))
  for (const kind of ['layers', 'counts', 'tables', 'manifest', 'diagnostics']) {
    object(p[kind], kind, ['manifest', 'diagnostics'].includes(kind) ? [] : keys[kind])
    for (const entry of Object.values(p[kind])) {
      assert(kind === 'layers' ? policy.layerStatuses.includes(entry) : integer(entry))
    }
  }

  const players = bounded(doc.players, limits.players, 1).length
  const player = n => integer(n) && n > 0 && n <= players
  const catalog = {
    attack: 'teams', winner: 'teams', team: 'teams', result: 'results', kind: 'eventKinds',
    site: 'sites', armorType: 'armor', hitRegion: 'hitRegions', agent: 'agents',
    effectAgent: 'agents', weapon: 'weapons', sidearm: 'weapons', primary: 'weapons'
  }
  function row(value, kind, required) {
    object(value, kind, required)
    for (const [name, field] of Object.entries(value)) {
      if (Object.hasOwn(catalog, name)) {
        assert((field === null && name !== 'kind') || policy[catalog[name]].includes(field))
      } else if (['p', 'target', 'caster'].includes(name)) {
        assert(player(field))
      } else if (name === 'label') {
        assert(field === 'Player ' + value.id)
      } else if (name === 'vector' || name === 'at') {
        assert(vector(field))
      } else if (name === 'extraVectors') {
        assert(Array.isArray(field) && field.every(vector))
      } else if (name === 'loadouts') {
        assert(Array.isArray(field))
      } else {
        assert(typeof field === 'boolean' || Number.isFinite(field) || field === null)
      }
    }
  }

  doc.players.forEach((entry, index) => {
    row(entry, 'player', ['id', 'label'])
    assert(entry.id === index + 1)
  })
  let loadouts = 0
  for (const round of bounded(doc.rounds, limits.rounds, 1)) {
    row(round, 'round', ['start', 'end'])
    assert(integer(round.start) && integer(round.end) && round.end > round.start)
    for (const item of round.loadouts ?? []) {
      assert(++loadouts <= limits.loadouts)
      row(item, 'loadout', ['p'])
    }
  }
  let previous = 0
  let gaps = 0
  let movement = 0
  for (const track of bounded(doc.tracks, players, 1)) {
    object(track, 'track', ['p', 'samples'])
    assert(player(track.p) && track.p > previous)
    previous = track.p
    const values = bounded(track.samples, (limits.samples - movement) * 6, 6)
    assert(values.length % 6 === 0 && values.every(Number.isFinite))
    movement += values.length / 6
    let time = -1
    for (let i = 0; i < values.length; i += 6) {
      assert(integer(values[i]) && values[i] > time)
      time = values[i]
    }
    for (const name of ['cuts', 'gaps']) {
      if (!Object.hasOwn(track, name)) continue
      const max = name === 'cuts' ? values.length / 6 - 1 : limits.gaps - gaps
      let after = values[0]
      for (const point of bounded(track[name], max)) {
        assert(integer(point) && point > after)
        after = point
      }
      if (name === 'gaps') gaps += track[name].length
    }
  }

  for (const [kind, required] of [['state', ['t', 'p']], ['event', ['t', 'kind']]]) {
    const group = kind + 's'
    let last = 0
    for (const entry of bounded(doc[group], limits[group])) {
      row(entry, kind, required)
      assert(integer(entry.t) && entry.t >= last)
      last = entry.t
    }
  }
  const expected = { players, rounds: doc.rounds.length, loadouts, movement }
  for (const [name, count] of Object.entries(expected)) assert(p.counts[name] === count)
}

// Exercise the policy independently of decoder availability.
export function checkPolicy(policy) {
  const columns = (key, value) => Object.fromEntries(policy.keys[key].map(name => [name, value]))
  const doc = {
    format: 'vrfview', version: 1, map: policy.maps.at(-1),
    players: [{ id: 1, label: 'Player 1', team: null, agent: null }],
    rounds: [{ number: 1, start: 0, end: 100 }],
    tracks: [{ p: 1, samples: [0, 1, 2, 3, 4, 5] }], states: [], events: [],
    provenance: {
      source: 'vrfkit', projection: 'native', redacted: true, sampleHz: 12, build: null,
      vrfkitVersion: policy.vrfkitVersion, notes: policy.notes,
      counts: { ...columns('counts', 0), players: 1, rounds: 1, movement: 1 },
      layers: columns('layers', 'empty'), tables: columns('tables', 0), diagnostics: {}, manifest: {}
    }
  }
  validate(doc, policy)
  for (const alter of [
    d => { d.map.url = 'unexpected' },
    d => { d.players[0].label = 'unexpected' },
    d => { d.provenance.redacted = false },
    d => { d.provenance.build = 'unexpected' },
    d => { d.provenance.counts.extra = 1 },
    d => { delete d.provenance.layers.movement },
    d => { d.tracks[0].samples[3] = 'unexpected' },
    d => { d.tracks[0].samples.push(...d.tracks[0].samples) },
    d => { d.states.push({ t: 1, p: 2, hp: 50 }) },
    d => { d.events.push({ t: 0, kind: 'shot', weapon: 'unexpected' }) },
    d => { d.rounds[0].loadouts = [{ p: 1, sidearm: 'unexpected' }] },
    d => { d.provenance.diagnostics.extra = 0 },
    d => { d.provenance.notes[0] = 'unexpected' }
  ]) {
    const changed = structuredClone(doc)
    alter(changed)
    assert.throws(() => validate(changed, policy), assert.AssertionError)
  }
}

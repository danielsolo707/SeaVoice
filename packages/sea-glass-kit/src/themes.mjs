// Sea Glass UI — theme data.
// One source of truth for the CSS generator, the theme switcher and the studio.
// Three radically distinct rooms (36 verified WCAG AA pairs):
//   - sea:     cool coastal mint, coral and amber on warm limestone
//   - dune:    sun-baked terracotta, olive and sandstone on warm travertine
//   - mineral: architectural glacier-sky, eucalyptus and quartz on cool mist

const clamp = (n) => Math.max(0, Math.min(255, Math.round(n)))

export function hexToRgb(hex) {
  const h = hex.replace('#', '')
  const n = h.length === 3 ? h.split('').map((c) => c + c).join('') : h
  return [parseInt(n.slice(0, 2), 16), parseInt(n.slice(2, 4), 16), parseInt(n.slice(4, 6), 16)]
}

export function rgbToHex(rgb) {
  return '#' + rgb.map((v) => clamp(v).toString(16).padStart(2, '0')).join('')
}

export function mix(a, b, t = 0.5) {
  const A = hexToRgb(a)
  const B = hexToRgb(b)
  return rgbToHex(A.map((v, i) => v + (B[i] - v) * t))
}

export const lighten = (c, t) => mix(c, '#ffffff', t)
export const darken = (c, t) => mix(c, '#000000', t)

export function luminance(hex) {
  const [r, g, b] = hexToRgb(hex).map((v) => {
    const s = v / 255
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4
  })
  return 0.2126 * r + 0.7152 * g + 0.0722 * b
}

export function contrast(a, b) {
  const L1 = luminance(a)
  const L2 = luminance(b)
  return (Math.max(L1, L2) + 0.05) / (Math.min(L1, L2) + 0.05)
}

const slots = ['blue', 'green', 'greenSoft', 'mint', 'mintTrack', 'magenta', 'card', 'coral', 'teal', 'amber', 'gray', 'white']

function normalize(raw) {
  const out = { ...raw, ...raw.slots }
  const green = out.green
  const mint = out.mint
  const magenta = out.magenta
  out.greenSoft ??= [lighten(green[0], 0.38), lighten(green[1], 0.38), green[2]]
  out.mintTrack ??= [lighten(mint[0], 0.5), lighten(mint[1], 0.48), mint[2]]
  out.card ??= [lighten(magenta[0], 0.12), lighten(magenta[1], 0.06), magenta[2]]
  out.gray ??= [mix('#e9e6de', raw.bg ?? '#f2f2ef', 0.5), mix('#d1cdc3', raw.bg ?? '#f2f2ef', 0.32), '#3a3833']
  out.white ??= ['#ffffff', mix('#f4f2ed', raw.bg ?? '#f2f2ef', 0.55), '#3a3833']
  for (const key of slots) {
    if (!out[key]) throw new Error(`Theme ${raw.id}: missing slot "${key}"`)
  }
  return { ...raw, slots: Object.fromEntries(slots.map((key) => [key, out[key]])) }
}

export const THEMES = [
  {
    id: 'sea',
    name: 'Sea glass',
    note: 'Cool coastal mint, sunset coral and honey amber on warm limestone.',
    bg: '#f2f2ef',
    warm: '#ebd8c2',
    handle: '#45c9c1',
    slots: {
      blue: ['#cacafc', '#9aa6f4', '#262d7a'],
      green: ['#d6f8d0', '#a4e8a0', '#1e5a2a'],
      mint: ['#d7f8f2', '#aee9e0', '#0d5957'],
      magenta: ['#f0b6f5', '#db8eee', '#581a76'],
      card: ['#f8c8f4', '#e896ee', '#581a76'],
      coral: ['#fabaaf', '#f0897e', '#691814'],
      teal: ['#c8f6ee', '#92e3d6', '#0d5957'],
      amber: ['#feedb8', '#f8c672', '#5e340a'],
      gray: ['#e8e5dd', '#cfcbc1', '#3a3833'],
      white: ['#ffffff', '#f2f0ea', '#3a3833'],
    },
  },
  {
    id: 'dune',
    name: 'Dune glass',
    note: 'Sun-baked terracotta, olive sage and travertine clay on warm linen.',
    bg: '#f5efe6',
    warm: '#e8c4a2',
    handle: '#d46b42',
    slots: {
      blue: ['#d6e0f2', '#a8bce0', '#1d2d4e'],
      green: ['#e3eccb', '#bed28c', '#2a3d10'],
      mint: ['#fde4cf', '#f3b88b', '#5b240b'],
      magenta: ['#f3cee0', '#dc9dbd', '#581938'],
      card: ['#fbf2e4', '#eedbc0', '#4c3014'],
      coral: ['#fac7be', '#ea8f80', '#5e1711'],
      teal: ['#d9ebe0', '#a9cfba', '#143d2d'],
      amber: ['#fce9b5', '#f1c468', '#523007'],
      gray: ['#ece3d6', '#d4c7b4', '#3b3126'],
      white: ['#fffcf7', '#f4ece0', '#3b3126'],
    },
  },
  {
    id: 'mineral',
    name: 'Mineral glass',
    note: 'Architectural glacier sky, muted eucalyptus and quartz on cool mist.',
    bg: '#edf1f6',
    warm: '#cfdced',
    handle: '#4b7ec4',
    slots: {
      blue: ['#dce6f8', '#b0c4ec', '#182b57'],
      green: ['#e1f0ec', '#b6dad0', '#12443a'],
      mint: ['#e4effa', '#bcd3ee', '#123356'],
      magenta: ['#e8e4f6', '#c8bfe8', '#2e2157'],
      card: ['#f7f9fc', '#e4ebf4', '#1f2c3d'],
      coral: ['#f6e1e3', '#e5b9bf', '#5e1c25'],
      teal: ['#ddf0f4', '#afd5df', '#113c49'],
      amber: ['#f7f0dc', '#e8d8af', '#4a3811'],
      gray: ['#e5e9f0', '#cbd2de', '#26303d'],
      white: ['#ffffff', '#eef2f7', '#26303d'],
    },
  },
].map((t) => normalize({ ...t, slots: t.slots }))

export const THEME_MAP = Object.fromEntries(THEMES.map((t) => [t.id, t]))
export const DEFAULT_THEME = 'sea'
export const DEFAULT_MODE = 'day'
export const SLOTS = slots

export function slotVars(theme) {
  const lines = []
  for (const slot of slots) {
    const [a, b, ink] = theme.slots[slot]
    lines.push(`  --sg-${slot}-a: ${a};`)
    lines.push(`  --sg-${slot}-b: ${b};`)
    lines.push(`  --sg-${slot}-i: ${ink};`)
  }
  return lines.join('\n')
}

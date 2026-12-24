import { createEffect, createSignal, Show } from "solid-js"

interface Props {
  id: string
  name?: string
  size?: number
  class?: string
}

/**
 * Renders sanitized monochrome SVG provider logos synced from models.dev
 * (`/provider-logos/<id>.svg`, validated against models.dev/logo.ts allowlist)
 * with a clean monogram fallback for custom providers.
 */
export function ProviderLogo(props: Props) {
  const [failed, setFailed] = createSignal(false)
  createEffect(() => {
    void props.id
    setFailed(false)
  })
  const size = () => props.size ?? 20
  const monogram = () => {
    const src = (props.name || props.id || "?").replace(/^custom-/i, "").trim()
    const parts = src.split(/[\s._-]+/).filter(Boolean)
    if (parts.length >= 2) return (parts[0][0] + parts[1][0]).toUpperCase()
    return src.slice(0, 2).toUpperCase() || "?"
  }
  const safeId = () => /^[a-z0-9._-]+$/i.test(props.id)

  return (
    <span
      class={`sv-plogo ${props.class ?? ""}`}
      style={{ width: `${size() + 10}px`, height: `${size() + 10}px` }}
      aria-hidden="true"
    >
      <Show
        when={safeId() && !failed()}
        fallback={
          <span class="sv-plogo__mono" style={{ "font-size": `${Math.max(9, Math.round(size() * 0.48))}px` }}>
            {monogram()}
          </span>
        }
      >
        <img
          src={`/provider-logos/${props.id}.svg`}
          alt=""
          width={size()}
          height={size()}
          class="sv-plogo__img"
          loading="lazy"
          onError={() => setFailed(true)}
        />
      </Show>
    </span>
  )
}

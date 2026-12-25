import { describe, expect, test } from "bun:test"
import {
  formatContext,
  formatCostPair,
  formatUsd,
  isModelExplicitlyFree,
  modalityLabel,
  parseModelRef,
  splitHighlight,
} from "../../../apps/desktop/src/components/providers/format.js"
import type { CatalogModelItem } from "../../../apps/desktop/src/lib/daemon.js"

const baseModel: CatalogModelItem = {
  id: "gpt-4o-mini",
  provider_id: "openai",
  model_type: "chat",
  name: "GPT-4o mini",
  release_date: "2024-07-18",
  status: "active",
  input_modalities: ["text"],
  output_modalities: ["text"],
  tools_supported: true,
  reasoning: { supported: false },
  service_tiers: [],
  limit: { context: 128_000, output: 16_384 },
  cost: { input: 0.15, output: 0.6 },
  variants: [],
  speeds: [],
  is_custom: false,
}

describe("cloud provider formatting helpers", () => {
  test("parseModelRef parses provider/model#variant cleanly", () => {
    expect(parseModelRef("openai/gpt-5-mini#minimal")).toEqual({
      provider_id: "openai",
      model_id: "gpt-5-mini",
      variant: "minimal",
    })
    expect(parseModelRef("openrouter/google/gemini-2.5-flash")).toEqual({
      provider_id: "openrouter",
      model_id: "google/gemini-2.5-flash",
      variant: undefined,
    })
    expect(parseModelRef("invalid")).toBeNull()
  })

  test("formatCostPair handles chat, free, and audio-per-minute transcription", () => {
    expect(formatCostPair(baseModel)).toBe("$0.15 / $0.60")
    expect(formatCostPair({ ...baseModel, cost: { input: 0, output: 0 } })).toBe("Free")
    expect(
      formatCostPair({
        ...baseModel,
        model_type: "transcription",
        cost: { input: 0, output: 0, audio_input: 0.0043, audio_input_unit: "minute" },
      }),
    ).toBe("$0.0043/min")
    expect(
      formatCostPair({
        ...baseModel,
        cost: { input: 0, output: 0, has_explicit_cost: false },
      }),
    ).toBe("—")
    expect(
      formatCostPair({
        ...baseModel,
        model_type: "image",
        cost: { input: 0, output: 0, has_explicit_cost: true, has_other_modality_cost: true },
      }),
    ).toBe("—")
    expect(isModelExplicitlyFree({ ...baseModel, cost: { input: 0, output: 0, has_explicit_cost: true } })).toBe(true)
    expect(isModelExplicitlyFree({ ...baseModel, cost: { input: 0, output: 0, has_explicit_cost: false } })).toBe(false)
    expect(isModelExplicitlyFree({ ...baseModel, model_type: "image", cost: { input: 0, output: 0, has_explicit_cost: true } })).toBe(false)
    expect(isModelExplicitlyFree({ ...baseModel, cost: { input: 0, output: 0, has_explicit_cost: true, has_other_modality_cost: true } })).toBe(false)
  })

  test("formatContext, formatUsd, splitHighlight, and modalityLabel work accurately", () => {
    expect(formatContext(1_000_000)).toBe("1M")
    expect(formatContext(128_000)).toBe("128K")
    expect(formatUsd(0)).toBe("$0.00")
    expect(formatUsd(0.0004)).toBe("<$0.001")
    expect(formatUsd(0.025)).toBe("$0.0250")
    expect(formatUsd(3.456)).toBe("$3.46")
    expect(splitHighlight("Claude Sonnet 4.5", "sonnet")).toEqual({
      before: "Claude ",
      match: "Sonnet",
      after: " 4.5",
    })
    expect(modalityLabel("transcription")).toBe("ASR")
    expect(modalityLabel("chat")).toBe("MT / Chat")
  })
})

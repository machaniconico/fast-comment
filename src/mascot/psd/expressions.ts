export const PSD_CORE_EXPRESSIONS = ['neutral', 'happy', 'thinking'] as const
export const PSD_EMOTION_EXPRESSIONS = [
  'laugh',
  'surprised',
  'sad',
  'worried',
  'angry',
  'shy'
] as const
export const PSD_EXPRESSIONS = [
  ...PSD_CORE_EXPRESSIONS,
  ...PSD_EMOTION_EXPRESSIONS
] as const

export type PsdCoreExpression = (typeof PSD_CORE_EXPRESSIONS)[number]
export type PsdEmotionExpression = (typeof PSD_EMOTION_EXPRESSIONS)[number]
export type PsdExpression = PsdCoreExpression | PsdEmotionExpression
export type PsdSelections = Record<PsdCoreExpression, number[]> &
  Partial<Record<PsdEmotionExpression, number[]>>

// Where an emotion without its own selection is drawn instead.
export const PSD_EXPRESSION_FALLBACK: Record<
  PsdEmotionExpression,
  PsdCoreExpression
> = {
  laugh: 'happy',
  shy: 'happy',
  surprised: 'neutral',
  sad: 'neutral',
  angry: 'neutral',
  worried: 'neutral'
}

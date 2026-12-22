<template>
    <div
        v-if="visible"
        class="reader-footnote-popup"
        role="dialog"
        aria-label="Примечание"
        @click.stop
        @pointerdown.stop
    >
        <div class="reader-footnote-popup__head">
            <span class="reader-footnote-popup__title">Примечание</span>
            <div class="reader-footnote-popup__actions">
                <q-btn
                    v-if="targetId"
                    flat
                    dense
                    no-caps
                    size="sm"
                    icon="la la-external-link-alt"
                    label="Перейти"
                    @click="$emit('jump', targetId)"
                />
                <q-btn
                    flat
                    dense
                    round
                    size="sm"
                    icon="la la-times"
                    aria-label="Закрыть примечание"
                    @click="$emit('close')"
                />
            </div>
        </div>
        <div class="reader-footnote-popup__body" v-html="html" />
    </div>
</template>

<script>
export default {
    name: 'ReaderFootnotePopup',
    props: {
        visible: {
            type: Boolean,
            default: false,
        },
        html: {
            type: String,
            default: '',
        },
        targetId: {
            type: String,
            default: '',
        },
    },
    emits: ['close', 'jump'],
};
</script>

<style scoped>
.reader-footnote-popup {
    position: fixed;
    left: 50%;
    bottom: 24px;
    transform: translateX(-50%);
    z-index: 4100;
    width: min(640px, calc(100vw - 24px));
    max-height: min(46vh, 360px);
    display: flex;
    flex-direction: column;
    border-radius: 14px;
    background: var(--reader-panel, #1e2430);
    color: var(--reader-text, #f0f3f9);
    border: 1px solid var(--reader-border, rgba(255, 255, 255, 0.16));
    box-shadow: 0 18px 40px rgba(0, 0, 0, 0.36);
    overflow: hidden;
}

.reader-footnote-popup__head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 8px 12px;
    border-bottom: 1px solid var(--reader-border, rgba(255, 255, 255, 0.12));
}

.reader-footnote-popup__title {
    font-size: 13px;
    font-weight: 700;
    opacity: 0.85;
}

.reader-footnote-popup__actions {
    display: inline-flex;
    align-items: center;
    gap: 4px;
}

.reader-footnote-popup__body {
    padding: 12px 14px;
    overflow-y: auto;
    font-size: 1rem;
    line-height: 1.55;
}

.reader-footnote-popup__body :deep(.reader-section-heading) {
    margin: 0 0 0.35em;
    font: inherit;
    font-weight: 700;
}

.reader-footnote-popup__body :deep(p) {
    margin: 0 0 0.55em;
}

.reader-footnote-popup__body :deep(p:last-child) {
    margin-bottom: 0;
}
</style>

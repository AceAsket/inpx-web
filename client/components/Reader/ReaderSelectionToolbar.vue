<template>
    <div
        v-if="visible"
        class="reader-selection-toolbar"
        :style="toolbarStyle"
        role="toolbar"
        aria-label="Действия с выделенным текстом"
        @mousedown.prevent
        @pointerdown.stop
        @click.stop
    >
        <div class="reader-selection-swatches">
            <button
                v-for="color in colors"
                :key="color.id"
                type="button"
                class="reader-selection-swatch"
                :style="{backgroundColor: color.swatch}"
                :title="`Выделить: ${color.label}`"
                :aria-label="`Выделить: ${color.label}`"
                @click="$emit('highlight', color.id)"
            />
        </div>
        <span class="reader-selection-divider" aria-hidden="true" />
        <button type="button" class="reader-selection-btn" title="Упоминания ранее" aria-label="Упоминания ранее" @click="$emit('lookup', 'mentions')">
            <q-icon name="la la-history" size="18px" /><span>Ранее</span>
        </button>
        <button type="button" class="reader-selection-btn" title="Словарь и перевод" aria-label="Словарь и перевод" @click="$emit('lookup', 'dictionary')">
            <q-icon name="la la-language" size="18px" /><span>Словарь</span>
        </button>
        <button
            type="button"
            class="reader-selection-btn"
            title="Добавить заметку"
            @click="$emit('note')"
        >
            <q-icon name="la la-sticky-note" size="16px" />
            <span>Заметка</span>
        </button>
        <button
            type="button"
            class="reader-selection-btn"
            title="Копировать цитату"
            @click="$emit('copy')"
        >
            <q-icon name="la la-copy" size="16px" />
            <span>Копировать</span>
        </button>
        <button
            type="button"
            class="reader-selection-btn"
            title="Сохранить закладку"
            @click="$emit('bookmark')"
        >
            <q-icon name="la la-bookmark" size="16px" />
        </button>
    </div>
</template>

<script>
import {HIGHLIGHT_COLORS} from './readerHighlightsUtils';

export default {
    name: 'ReaderSelectionToolbar',
    props: {
        visible: {
            type: Boolean,
            default: false,
        },
        x: {
            type: Number,
            default: 0,
        },
        y: {
            type: Number,
            default: 0,
        },
    },
    emits: ['highlight', 'note', 'copy', 'bookmark', 'lookup'],
    computed: {
        colors() {
            return HIGHLIGHT_COLORS;
        },
        toolbarStyle() {
            const viewportWidth = typeof window !== 'undefined' ? window.innerWidth : 1024;
            const width = viewportWidth <= 600 ? 340 : 570;
            const left = Math.max(12, Math.min(viewportWidth - width - 12, Math.round(this.x - width / 2)));
            const top = Math.max(12, Math.round(this.y));
            return {
                left: `${left}px`,
                top: `${top}px`,
            };
        },
    },
};
</script>

<style scoped>
.reader-selection-toolbar {
    position: fixed;
    z-index: 4200;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 6px 8px;
    border-radius: 12px;
    background: var(--reader-panel, #1e2430);
    color: var(--reader-text, #f0f3f9);
    border: 1px solid var(--reader-border, rgba(255, 255, 255, 0.14));
    box-shadow: 0 12px 28px rgba(0, 0, 0, 0.32);
    max-width: calc(100vw - 24px);
    overflow-x: auto;
    user-select: none;
}

.reader-selection-swatches {
    display: inline-flex;
    align-items: center;
    gap: 5px;
}

.reader-selection-swatch {
    width: 20px;
    height: 20px;
    border-radius: 50%;
    border: 2px solid rgba(255, 255, 255, 0.45);
    cursor: pointer;
    padding: 0;
    transition: transform 0.12s ease;
}

.reader-selection-swatch:hover {
    transform: scale(1.16);
}

.reader-selection-divider {
    width: 1px;
    height: 20px;
    background: var(--reader-border, rgba(255, 255, 255, 0.16));
}

.reader-selection-btn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 28px;
    padding: 0 8px;
    border: 0;
    border-radius: 8px;
    background: transparent;
    color: inherit;
    font-size: 12px;
    font-weight: 500;
    cursor: pointer;
    white-space: nowrap;
}

.reader-selection-btn:hover {
    background: rgba(128, 128, 128, 0.22);
}

@media (max-width: 600px) {
    .reader-selection-toolbar { gap:3px; padding-inline:5px; }
    .reader-selection-btn { padding:0 5px; }
    .reader-selection-swatches { gap:3px; flex-shrink:0; }
    .reader-selection-btn span {
        display: none;
    }
}
</style>

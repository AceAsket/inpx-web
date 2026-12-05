<template>
    <div class="genre-filter-editor">
        <div class="genre-filter-modes" role="radiogroup" aria-label="Режим фильтрации жанров">
            <q-btn
                v-for="option in modeOptions"
                :key="option.value"
                :unelevated="currentMode === option.value"
                :outline="currentMode !== option.value"
                dense
                no-caps
                :color="currentMode === option.value ? 'primary' : undefined"
                :disable="busy"
                :label="option.label"
                @click="setMode(option.value)"
            />
        </div>

        <div class="genre-filter-presets">
            <div class="genre-filter-presets__group">
                <span class="genre-filter-presets__label">Быстрые пресеты:</span>
                <q-btn
                    v-for="preset in builtinPresets"
                    :key="preset.id"
                    outline
                    dense
                    no-caps
                    size="sm"
                    color="primary"
                    :disable="busy"
                    :label="preset.name"
                    :title="preset.description"
                    @click="applyPreset(preset)"
                />
            </div>
            <div v-if="customPresets.length" class="genre-filter-presets__group">
                <span class="genre-filter-presets__label">Сохранённые пресеты:</span>
                <span
                    v-for="preset in customPresets"
                    :key="preset.id"
                    class="genre-custom-preset"
                >
                    <button
                        type="button"
                        class="genre-custom-preset__apply"
                        :disabled="busy"
                        :title="presetSummary(preset)"
                        @click="applyPreset(preset)"
                    >
                        <span>{{ preset.name }}</span>
                        <span v-if="preset.child" class="genre-custom-preset__tag">Детский</span>
                    </button>
                    <button
                        type="button"
                        class="genre-custom-preset__delete"
                        :disabled="busy"
                        :aria-label="`Удалить пресет: ${preset.name}`"
                        title="Удалить пресет"
                        @click.stop="$emit('delete-preset', preset)"
                    >
                        <q-icon name="la la-times" size="13px" aria-hidden="true" />
                    </button>
                </span>
            </div>
        </div>

        <template v-if="currentMode !== 'none'">
            <p class="genre-filter-hint">
                {{ currentMode === 'allow'
                    ? 'В каталоге, поиске, подборках и OPDS останутся только книги с выбранными жанрами.'
                    : 'Книги с выбранными жанрами будут скрыты в каталоге, поиске, подборках и OPDS.' }}
            </p>

            <q-toggle
                :model-value="currentChild"
                :disable="busy"
                dense
                label="Помечать профиль как детский"
                @update:model-value="setChild"
            />

            <div class="genre-filter-toolbar">
                <q-input
                    v-model="search"
                    outlined
                    dense
                    clearable
                    :disable="busy"
                    placeholder="Найти жанр"
                    class="genre-filter-search"
                />
                <span class="genre-filter-count">Выбрано: {{ currentGenres.length }}</span>
                <q-btn
                    v-if="currentGenres.length"
                    flat
                    dense
                    no-caps
                    color="negative"
                    :disable="busy"
                    label="Сбросить"
                    @click="clearGenres"
                />
            </div>

            <div v-if="extraGenres.length" class="genre-filter-extra-note">
                Ещё {{ extraGenres.length }} код(ов) жанров из пресета сохранятся, даже если их нет в текущем каталоге.
            </div>

            <div class="genre-filter-tree-box">
                <div v-if="loadingGenres" class="genre-filter-loading">
                    Загрузка списка жанров…
                </div>
                <q-tree
                    v-else
                    v-model:expanded="expanded"
                    :ticked="visibleTicked"
                    :nodes="treeNodes"
                    node-key="key"
                    tick-strategy="leaf"
                    :filter="search"
                    no-nodes-label="Жанров нет"
                    no-results-label="Ничего не найдено"
                    @update:ticked="onTickedChange"
                />
            </div>

            <div class="genre-filter-save-preset">
                <q-input
                    v-model="presetName"
                    outlined
                    dense
                    clearable
                    maxlength="80"
                    :disable="busy"
                    placeholder="Название нового пресета"
                    class="genre-filter-save-preset__input"
                    @keyup.enter.prevent="saveAsPreset"
                />
                <q-btn
                    outline
                    dense
                    no-caps
                    color="primary"
                    :disable="busy || !canSavePreset"
                    label="Сохранить пресет"
                    @click="saveAsPreset"
                />
            </div>
        </template>
    </div>
</template>

<script>
const profileGenreFilter = require('../../../../shared/ProfileGenreFilter');

export default {
    name: 'ProfileGenreFilterEditor',
    props: {
        modelValue: {
            type: Object,
            default: () => profileGenreFilter.emptyFilter(),
        },
        genreTree: {
            type: Array,
            default: () => [],
        },
        customPresets: {
            type: Array,
            default: () => [],
        },
        busy: {
            type: Boolean,
            default: false,
        },
        loadingGenres: {
            type: Boolean,
            default: false,
        },
    },
    emits: ['update:modelValue', 'save-preset', 'delete-preset'],
    data() {
        return {
            search: '',
            expanded: [],
            presetName: '',
            modeOptions: [
                {value: 'none', label: 'Без ограничений'},
                {value: 'exclude', label: 'Скрыть выбранные'},
                {value: 'allow', label: 'Только выбранные'},
            ],
        };
    },
    computed: {
        builtinPresets() {
            return profileGenreFilter.BUILTIN_PRESETS;
        },
        currentMode() {
            const mode = String(this.modelValue?.mode || 'none').trim().toLowerCase();
            return mode === 'allow' || mode === 'exclude' ? mode : 'none';
        },
        currentGenres() {
            return profileGenreFilter.normalizeGenresList(this.modelValue?.genres || []);
        },
        currentChild() {
            return this.currentMode !== 'none' && this.modelValue?.child === true;
        },
        treeNodes() {
            const result = [];
            for (const section of this.genreTree || []) {
                if (!section || !Array.isArray(section.value))
                    continue;
                const children = [];
                for (const genre of section.value) {
                    const code = String(genre?.value || '').trim().toLowerCase();
                    if (!code)
                        continue;
                    children.push({
                        label: genre.name ? `${genre.name} (${code})` : code,
                        key: code,
                    });
                }
                if (children.length) {
                    result.push({
                        label: section.name || 'Жанры',
                        key: `r-${section.name || result.length}`,
                        children,
                    });
                }
            }
            return result;
        },
        treeKeySet() {
            const keys = new Set();
            for (const section of this.treeNodes) {
                for (const child of section.children)
                    keys.add(child.key);
            }
            return keys;
        },
        visibleTicked() {
            return this.currentGenres.filter((code) => this.treeKeySet.has(code));
        },
        extraGenres() {
            return this.currentGenres.filter((code) => !this.treeKeySet.has(code));
        },
        canSavePreset() {
            return this.currentMode !== 'none'
                && this.currentGenres.length > 0
                && String(this.presetName || '').trim().length > 0;
        },
    },
    watch: {
        customPresets(next, prev) {
            if (Array.isArray(next) && Array.isArray(prev) && next.length > prev.length)
                this.presetName = '';
        },
    },
    methods: {
        emitFilter(mode, genres, child) {
            if (mode === 'none') {
                this.$emit('update:modelValue', profileGenreFilter.emptyFilter());
                return;
            }
            this.$emit('update:modelValue', {
                mode,
                genres: profileGenreFilter.normalizeGenresList(genres),
                child: child === true,
            });
        },
        setMode(mode) {
            if (mode === 'none') {
                this.emitFilter('none', [], false);
                return;
            }
            this.emitFilter(mode, this.currentGenres, this.currentChild);
        },
        setChild(value) {
            this.emitFilter(this.currentMode, this.currentGenres, value === true);
        },
        applyPreset(preset) {
            if (!preset)
                return;
            this.emitFilter(preset.mode, preset.genres || [], preset.child === true);
        },
        clearGenres() {
            this.emitFilter(this.currentMode, [], this.currentChild);
        },
        onTickedChange(nextTicked) {
            const combined = [...(Array.isArray(nextTicked) ? nextTicked : []), ...this.extraGenres];
            this.emitFilter(this.currentMode, combined, this.currentChild);
        },
        saveAsPreset() {
            if (!this.canSavePreset || this.busy)
                return;
            this.$emit('save-preset', {
                name: String(this.presetName || '').trim(),
                mode: this.currentMode,
                genres: [...this.currentGenres],
                child: this.currentChild,
            });
        },
        presetSummary(preset) {
            const modeLabel = preset.mode === 'allow' ? 'Только выбранные' : 'Скрыть выбранные';
            const count = Array.isArray(preset.genres) ? preset.genres.length : 0;
            return `${modeLabel}: ${count}`;
        },
    },
};
</script>

<style scoped>
.genre-filter-editor {
    display: flex;
    flex-direction: column;
    gap: 10px;
}

.genre-filter-modes {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
}

.genre-filter-presets {
    display: flex;
    flex-direction: column;
    gap: 8px;
}

.genre-filter-presets__group {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
}

.genre-filter-presets__label {
    font-size: 12px;
    color: var(--app-muted);
    margin-right: 2px;
}

.genre-custom-preset {
    display: inline-flex;
    align-items: center;
    border: 1px solid var(--app-border);
    border-radius: 999px;
    background: var(--app-surface);
    overflow: hidden;
}

.genre-custom-preset__apply,
.genre-custom-preset__delete {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    border: 0;
    background: transparent;
    color: var(--app-text);
    font: inherit;
    font-size: 12px;
    cursor: pointer;
}

.genre-custom-preset__apply {
    padding: 4px 8px 4px 10px;
}

.genre-custom-preset__apply:hover {
    background: var(--app-surface-3);
}

.genre-custom-preset__tag {
    padding: 1px 6px;
    border-radius: 999px;
    font-size: 10px;
    font-weight: 700;
    background: rgba(15, 159, 143, 0.14);
    color: var(--app-link);
}

.genre-custom-preset__delete {
    padding: 4px 7px;
    color: var(--app-muted);
    border-left: 1px solid var(--app-border);
}

.genre-custom-preset__delete:hover {
    color: var(--q-negative, #c10015);
    background: rgba(193, 0, 21, 0.08);
}

.genre-filter-hint {
    margin: 0;
    font-size: 12px;
    line-height: 1.45;
    color: var(--app-muted);
}

.genre-filter-toolbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
}

.genre-filter-search {
    flex: 1 1 180px;
}

.genre-filter-count {
    font-size: 12px;
    font-weight: 700;
    color: var(--app-muted);
}

.genre-filter-extra-note {
    font-size: 11px;
    color: var(--app-muted);
}

.genre-filter-tree-box {
    max-height: 240px;
    overflow-y: auto;
    padding: 6px 8px;
    border: 1px solid var(--app-border);
    border-radius: 12px;
    background: var(--app-surface);
}

.genre-filter-loading {
    padding: 12px 6px;
    font-size: 12px;
    color: var(--app-muted);
}

.genre-filter-save-preset {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
}

.genre-filter-save-preset__input {
    flex: 1 1 200px;
}
</style>

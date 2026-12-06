<template>
    <DialogSurface :model-value="modelValue" variant="random-book" @update:model-value="value => emit('update:modelValue', value)">
        <template #header>
            <span class="random-book__header-title">
                <q-icon name="la la-dice" size="22px" />
                Случайная книга
            </span>
        </template>

        <div class="random-book">
            <div class="random-book__filters">
                <q-select
                    v-model="selectedExt"
                    :options="extOptions"
                    emit-value
                    map-options
                    outlined
                    dense
                    options-dense
                    label="Формат"
                    class="random-book__select"
                    @update:model-value="resetAndRoll"
                />
                <q-select
                    v-model="selectedGenre"
                    :options="genreOptions"
                    emit-value
                    map-options
                    outlined
                    dense
                    options-dense
                    clearable
                    use-input
                    input-debounce="0"
                    label="Жанр"
                    class="random-book__select random-book__select--genre"
                    @filter="filterGenres"
                    @update:model-value="resetAndRoll"
                />
                <q-toggle
                    v-if="config.profileAuthorized"
                    v-model="unreadOnly"
                    dense
                    label="Непрочитанные"
                    @update:model-value="resetAndRoll"
                />
            </div>

            <div v-if="loading && !book" class="random-book__state" role="status">
                <q-spinner size="26px" color="primary" />
                <span>Подбираем случайную книгу…</span>
            </div>

            <div v-else-if="error" class="random-book__state random-book__state--error" role="alert">
                <q-icon name="la la-exclamation-circle" size="24px" />
                <span>{{ error }}</span>
            </div>

            <div v-else-if="!book" class="random-book__state">
                <q-icon name="la la-book-open" size="28px" />
                <span>Подходящих книг не найдено. Попробуйте ослабить фильтры.</span>
            </div>

            <div v-else class="random-book__card">
                <div class="random-book__cover" @click="openActions">
                    <BookCover :book="book" />
                </div>
                <div class="random-book__info">
                    <h3 class="random-book__title">{{ book.title || 'Без названия' }}</h3>
                    <div v-if="book.author" class="random-book__author">{{ book.author }}</div>
                    <div v-if="book.series" class="random-book__series">
                        {{ book.series }}<span v-if="book.serno"> · Том {{ book.serno }}</span>
                    </div>
                    <div class="random-book__meta">
                        <span v-if="book.ext">{{ String(book.ext).toUpperCase() }}</span>
                        <span v-if="book.lang">{{ String(book.lang).toUpperCase() }}</span>
                        <span v-if="Number(book.librate) > 0">★ {{ book.librate }}</span>
                        <span v-if="genreLabel">{{ genreLabel }}</span>
                    </div>
                    <p v-if="annotation" class="random-book__annotation">{{ annotation }}</p>
                    <div v-if="totalCandidates > 0" class="random-book__pool">
                        Выбрано из {{ totalCandidates.toLocaleString('ru-RU') }} книг
                    </div>
                </div>
            </div>
        </div>

        <template #footer>
            <q-btn
                outline
                no-caps
                icon="la la-dice"
                label="Другую книгу"
                :loading="loading"
                @click="roll"
            />
            <q-btn
                v-if="book"
                flat
                no-caps
                label="Карточка"
                @click="openActions"
            />
            <q-btn
                v-if="book && canRead"
                unelevated
                no-caps
                color="primary"
                icon="la la-book-open"
                label="Читать"
                @click="openReader"
            />
        </template>
    </DialogSurface>
</template>

<script setup>
import {computed, inject, ref, watch} from 'vue';
import {useRoute} from 'vue-router';
import DialogSurface from '../share/DialogSurface.vue';
import BookCover from './BookCover.vue';
import {libraryContextKey} from './libraryContext';
import {bookUid, readable} from './libraryModel';
import {effectiveCatalogScope} from './catalogSearchModel';

const props = defineProps({
    modelValue: Boolean,
    initialFilters: {type: Object, default: () => ({})},
});
const emit = defineEmits(['update:modelValue']);
const library = inject(libraryContextKey);
const route = useRoute();
const config = library.config;
const settings = library.settings;

const book = ref(null);
const totalCandidates = ref(0);
const loading = ref(false);
const error = ref('');
const annotation = ref('');
const unreadOnly = ref(true);
const selectedExt = ref('');
const selectedGenre = ref('');
const genreSearch = ref('');
const seenUids = ref([]);
let rollSeq = 0;

const extOptions = [
    {label: 'Любой формат', value: ''},
    {label: 'FB2', value: 'fb2'},
    {label: 'EPUB', value: 'epub'},
    {label: 'FB2 / EPUB', value: 'fb2,epub'},
];

const allGenreOptions = computed(() => {
    const map = library.genreMap.value;
    if (!(map instanceof Map))
        return [];
    return Array.from(map.entries())
        .map(([value, label]) => ({value, label: `${label} (${value})`}))
        .sort((left, right) => left.label.localeCompare(right.label, 'ru'));
});

const genreOptions = computed(() => {
    const q = genreSearch.value.trim().toLowerCase();
    if (!q)
        return allGenreOptions.value.slice(0, 60);
    return allGenreOptions.value.filter((item) => item.label.toLowerCase().includes(q)).slice(0, 60);
});

const canRead = computed(() => Boolean(book.value && readable(book.value, config.value)));
const genreLabel = computed(() => {
    if (!book.value || !book.value.genre)
        return '';
    const first = String(book.value.genre).split(',').map((item) => item.trim()).find(Boolean);
    if (!first)
        return '';
    const map = library.genreMap.value;
    return (map instanceof Map && map.get(first)) || first;
});

function filterGenres(value, update) {
    update(() => {
        genreSearch.value = String(value || '');
    });
}

function buildFilters() {
    const scope = effectiveCatalogScope(route.query || {}, settings.value, config.value);
    const merged = {...scope, ...(props.initialFilters || {})};
    if (selectedExt.value)
        merged.ext = selectedExt.value;
    if (selectedGenre.value)
        merged.genre = selectedGenre.value;
    return merged;
}

async function loadAnnotationFor(targetBook, seq) {
    const uid = bookUid(targetBook);
    if (!uid)
        return;
    try {
        const res = await library.api.getBookPreview(uid);
        if (seq !== rollSeq)
            return;
        const text = String(res?.bookPreview?.annotation || '').replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ').trim();
        annotation.value = text.length > 360 ? `${text.slice(0, 357)}…` : text;
    } catch {
        // Optional preview; ignore quietly
    }
}

async function roll() {
    if (!props.modelValue)
        return;
    const seq = ++rollSeq;
    loading.value = true;
    error.value = '';
    annotation.value = '';
    try {
        const filters = buildFilters();
        const request = {
            filters,
            unreadOnly: Boolean(config.value.profileAuthorized && unreadOnly.value),
            excludeUids: seenUids.value.slice(-50),
        };
        let response = await library.api.catalogRandomBook(request);
        if (seq !== rollSeq)
            return;
        if (!response.book && seenUids.value.length > 0 && Number(response.totalCandidates) > 0) {
            seenUids.value = [];
            response = await library.api.catalogRandomBook({...request, excludeUids: []});
            if (seq !== rollSeq)
                return;
        }
        totalCandidates.value = Number(response.totalCandidates) || 0;
        book.value = response.book || null;
        if (book.value) {
            const uid = bookUid(book.value);
            if (uid && !seenUids.value.includes(uid))
                seenUids.value.push(uid);
            loadAnnotationFor(book.value, seq);
        }
    } catch (e) {
        if (seq === rollSeq)
            error.value = e.message || 'Не удалось подобрать книгу';
    } finally {
        if (seq === rollSeq)
            loading.value = false;
    }
}

function resetAndRoll() {
    seenUids.value = [];
    roll();
}

function openActions() {
    if (!book.value)
        return;
    const chosen = book.value;
    emit('update:modelValue', false);
    library.openActions(chosen);
}

function openReader() {
    if (!book.value)
        return;
    const chosen = book.value;
    emit('update:modelValue', false);
    library.openBook(chosen);
}

watch(() => props.modelValue, (visible) => {
    if (visible) {
        library.ensureGenres().catch(() => {});
        if (!book.value)
            roll();
    } else {
        rollSeq++;
    }
}, {immediate: true});
</script>

<style scoped>
.random-book__header-title {
    display: inline-flex;
    align-items: center;
    gap: 8px;
}

.random-book {
    width: 100%;
    color: var(--app-text);
}

.random-book__filters {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
    margin-bottom: 18px;
}

.random-book__select {
    min-width: 145px;
    flex: 1 1 145px;
}

.random-book__select--genre {
    flex: 1.4 1 180px;
}

.random-book__state {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 10px;
    min-height: 180px;
    text-align: center;
    color: var(--app-muted);
}

.random-book__state--error {
    color: var(--app-danger);
}

.random-book__card {
    display: grid;
    grid-template-columns: 120px minmax(0, 1fr);
    gap: 18px;
    align-items: start;
}

.random-book__cover {
    cursor: pointer;
}

.random-book__info {
    min-width: 0;
}

.random-book__title {
    font-size: 18px;
    font-weight: 600;
    line-height: 1.3;
    margin: 0 0 4px;
    overflow-wrap: anywhere;
}

.random-book__author {
    font-size: 14px;
    color: var(--app-muted);
    margin-bottom: 4px;
}

.random-book__series {
    font-size: 13px;
    color: var(--app-primary);
    margin-bottom: 8px;
}

.random-book__meta {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-bottom: 10px;
}

.random-book__meta span {
    font-size: 11px;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--app-surface-2);
    color: var(--app-text);
}

.random-book__annotation {
    font-size: 13px;
    line-height: 1.55;
    color: var(--app-muted);
    margin: 0 0 8px;
}

.random-book__pool {
    font-size: 11px;
    color: var(--app-muted);
}

@media (max-width: 520px) {
    .random-book__card {
        grid-template-columns: 92px minmax(0, 1fr);
        gap: 12px;
    }
}
</style>

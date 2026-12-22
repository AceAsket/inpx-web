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
                <q-select v-model="filters.genre" class="random-book__genres" :options="genreOptions" label="Жанры" multiple emit-value clearable
                    :display-value="genreSelection" outlined dense options-dense use-input input-debounce="0" @filter="filterGenres" />
                <q-select v-model="filters.ext" :options="extOptions" label="Форматы" multiple emit-value clearable
                    :display-value="codesLabel(filters.ext)" outlined dense options-dense />
                <q-select v-model="filters.lang" :options="langOptions" label="Языки" multiple emit-value clearable
                    :display-value="codesLabel(filters.lang)" outlined dense options-dense />
                <q-select v-if="sourceOptions.length > 2 || initial.sourceId" v-model="filters.sourceId" class="random-book__source"
                    :options="sourceOptions" label="Библиотека" emit-value map-options outlined dense options-dense />
                <q-select v-model="filters.librate" :options="ratingOptions" label="Оценка" emit-value map-options outlined dense options-dense />
                <q-select v-model="filters.days" :options="periodOptions" label="Поступление" emit-value map-options outlined dense options-dense />
            </div>
            <div class="random-book__tools">
                <q-toggle v-if="config.profileAuthorized" v-model="unreadOnly" dense label="Непрочитанные" />
                <q-btn flat dense no-caps icon="la la-undo" label="Сбросить" :disable="!hasFilters" @click="resetFilters" />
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
                <button type="button" class="random-book__cover" aria-label="Открыть карточку книги" @click="openActions">
                    <BookCover :book="book" />
                </button>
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
                        <span v-if="filters.days && book.date">Добавлена {{ dayjs(book.date).format('DD.MM.YYYY') }}</span>
                        <span v-if="genreLabel">{{ genreLabel }}</span>
                    </div>
                    <p v-if="annotation" class="random-book__annotation">{{ annotation }}</p>
                    <div v-if="totalCandidates > 0" class="random-book__pool">
                        По фильтрам каталога · {{ totalCandidates.toLocaleString('ru-RU') }}
                    </div>
                </div>
            </div>
        </div>

        <template #footer>
            <q-btn
                outline
                no-caps
                :icon="$q.screen.width < 520 ? undefined : 'la la-dice'"
                :label="$q.screen.width < 390 ? 'Другую' : 'Другую книгу'"
                aria-label="Другую книгу"
                class="random-book__action"
                :loading="loading"
                @click="roll"
            />
            <q-btn
                v-if="book"
                flat
                no-caps
                label="Карточка"
                class="random-book__action"
                @click="openActions"
            />
            <q-btn
                v-if="book && canRead"
                unelevated
                no-caps
                color="primary"
                :icon="$q.screen.width < 520 ? undefined : 'la la-book-open'"
                class="random-book__action"
                label="Читать"
                @click="openReader"
            />
        </template>
    </DialogSurface>
</template>

<script setup>
import {computed, inject, onBeforeUnmount, reactive, ref, watch} from 'vue';
import dayjs from 'dayjs';
import {useRoute} from 'vue-router';
import DialogSurface from '../share/DialogSurface.vue';
import BookCover from './BookCover.vue';
import {libraryContextKey} from './libraryContext';
import {bookUid, readable} from './libraryModel';
import {effectiveCatalogScope} from './catalogSearchModel';
import {languageOptions} from './catalogLanguages';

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
const initial = {...effectiveCatalogScope(route.query, settings.value, config.value), ...props.initialFilters};
const filters = reactive({
    genre: splitCodes(initial.genre),
    ext: splitCodes(initial.ext),
    lang: splitCodes(initial.lang),
    sourceId: initial.sourceId || '',
    librate: 0,
    days: 0,
});
const genreSearch = ref('');
const catalogOptions = ref({extList: [], langList: []});
const recentUids = [];
const recentLimit = 50;
let rollSeq = 0;
let rollTimer;

const ratingOptions = [
    {label: 'Любая', value: 0},
    {label: 'Только 5 ★', value: 5},
    ...[4, 3, 2, 1].map(value => ({label: `От ${value} ★`, value})),
];
const periodOptions = [
    {label: 'За всё время', value: 0},
    {label: 'За 7 дней', value: 7},
    {label: 'За 30 дней', value: 30},
    {label: 'За 90 дней', value: 90},
    {label: 'За 365 дней', value: 365},
];
const sourceOptions = computed(() => [
    {label: 'Все библиотеки', value: ''},
    ...(config.value.librarySources || []).map(source => ({label: source.name || source.id, value: source.id})),
]);
const langOptions = computed(() => languageOptions([...catalogOptions.value.langList, ...splitCodes(initial.lang)]));
const extOptions = computed(() => {
    const formats = catalogOptions.value.extList;
    const codes = [...(formats.length ? formats : ['fb2', 'epub']), ...splitCodes(initial.ext)];
    return [...new Set(codes.map(code => code.toLowerCase()))].sort().map(value => ({label: value.toUpperCase(), value}));
});

function splitCodes(value) {
    return String(value || '').toLowerCase().split(/[,|]/).map(code => code.trim()).filter(Boolean);
}

function codesLabel(codes) {
    return codes?.map(code => code.toUpperCase()).join(', ') || '';
}

const genreSelection = computed(() => filters.genre?.map(code => library.genreMap.value.get(code) || code).join(', ') || '');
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
        return allGenreOptions.value;
    return allGenreOptions.value.filter(item => item.label.toLowerCase().includes(q));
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
    const result = {};
    for (const key of ['ext', 'genre', 'lang']) {
        if (filters[key]?.length) result[key] = filters[key].join(key === 'ext' ? '|' : ',');
    }
    if (filters.sourceId) result.sourceId = filters.sourceId;
    if (filters.librate) result.librate = filters.librate;
    if (filters.days) {
        const today = dayjs();
        const from = today.subtract(filters.days - 1, 'day');
        result.date = from.format('YYYY-MM-DD') + ',' + today.format('YYYY-MM-DD');
    }
    return result;
}

const hasFilters = computed(() => (config.value.profileAuthorized && unreadOnly.value) || Object.keys(buildFilters()).length > 0);

function resetFilters() {
    Object.assign(filters, {genre: [], ext: [], lang: [], sourceId: '', librate: 0, days: 0});
    genreSearch.value = '';
    unreadOnly.value = false;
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
        const request = {
            filters: buildFilters(),
            unreadOnly: Boolean(config.value.profileAuthorized && unreadOnly.value),
            excludeUids: recentUids.slice(),
        };
        let response = await library.api.catalogRandomBook(request);
        if (seq !== rollSeq)
            return;
        if (!response.book && recentUids.length > 0 && Number(response.totalCandidates) > 0) {
            recentUids.length = 0;
            response = await library.api.catalogRandomBook({...request, excludeUids: []});
            if (seq !== rollSeq)
                return;
        }
        totalCandidates.value = Number(response.totalCandidates) || 0;
        book.value = response.book || null;
        if (book.value) {
            const uid = bookUid(book.value);
            if (uid) {
                recentUids.push(uid);
                if (recentUids.length > recentLimit) recentUids.shift();
            }
            loadAnnotationFor(book.value, seq);
        }
    } catch (e) {
        if (seq === rollSeq) {
            book.value = null;
            error.value = e.message || 'Не удалось подобрать книгу';
        }
    } finally {
        if (seq === rollSeq)
            loading.value = false;
    }
}

watch([filters, unreadOnly], () => {
    // Combine rapid multi-select edits and discard previews from the previous pool.
    clearTimeout(rollTimer);
    rollSeq++;
    book.value = null;
    recentUids.length = 0;
    loading.value = true;
    rollTimer = setTimeout(roll, 200);
});

onBeforeUnmount(() => {
    clearTimeout(rollTimer);
    rollSeq++;
});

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
        library.ensureGenres().then(options => {
            if (options) catalogOptions.value = options;
        }).catch(() => {});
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
    display: grid;
    grid-template-columns: minmax(0, 1.4fr) repeat(2, minmax(0, 1fr));
    gap: 10px;
}
.random-book__genres:nth-last-child(5) {
    grid-column: span 2;
}
.random-book__filters :deep(.q-field__native) {
    flex-wrap: nowrap;
}
.random-book__genres :deep(.q-field__input) {
    min-width: 6px !important;
}
.random-book__genres:focus-within :deep(.q-field__input) {
    min-width: 50px !important;
}
.random-book__filters :deep(.q-field__native > span) {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 100%;
}
.random-book__tools {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    margin: 10px 0 16px;
}
.random-book__tools .q-btn {
    margin-left: auto;
    color: var(--app-link);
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
    background: none;
    border: 0;
    padding: 0;
    width: 100%;
}

.random-book__info {
    min-width: 0;
    overflow-wrap: anywhere;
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

@media (max-width: 560px) {
    .random-book__filters {grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 8px;}
    .random-book__genres, .random-book__source {grid-column: span 2;}
    .random-book__filters :deep(.q-field__control) {padding: 0 8px;}
    .random-book__filters :deep(.q-field__append) {padding-left: 2px;}
    .random-book__action {padding-inline: 8px;}
    .random-book__tools {font-size: 13px;}
    .random-book__tools .q-btn {font-size: 12px;}
    .random-book__card {
        grid-template-columns: 92px minmax(0, 1fr);
        gap: 12px;
    }
}
@media (max-width: 389px) {
    .random-book__action {padding-inline: 5px;}
    .random-book__filters :deep(.q-field__control) {font-size: 13px;}
    .random-book__filters :deep(.q-field__append .q-icon) {font-size: 18px;}
}
</style>

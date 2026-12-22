<template>
    <DialogSurface v-model="dialogVisible" variant="relink">
        <template #header><h2 class="book-relink__title">Найти замену книги</h2></template>
        <div class="book-relink">
            <p class="book-relink__intro">
                <template v-if="percentText">Сохранено {{ percentText }} чтения. </template>
                Выберите эту же книгу в текущей библиотеке (FB2 или EPUB).
            </p>
            <div v-if="book.textSnippet" class="book-relink__snippet">{{ book.textSnippet }}</div>
            <form class="book-relink__form" @submit.prevent="search">
                <q-input v-model="titleQuery" outlined dense label="Название" :disable="busy || saving" />
                <q-input v-model="authorQuery" outlined dense label="Автор" :disable="busy || saving" />
                <q-select
                    v-model="extQuery"
                    outlined
                    dense
                    emit-value
                    map-options
                    label="Формат"
                    :options="extOptions"
                    :disable="busy || saving"
                />
                <q-btn
                    outline
                    no-caps
                    type="submit"
                    icon="la la-search"
                    label="Найти"
                    :loading="busy"
                    :disable="saving || (!titleQuery.trim() && !authorQuery.trim())"
                />
            </form>
            <div v-if="error" role="alert" class="book-relink__error">{{ error }}</div>
            <div v-if="searched && !busy" class="book-relink__count">
                Найдено: {{ total }}<span v-if="total > 20">. Показаны первые 20 книг; уточните запрос.</span>
            </div>
            <div v-if="candidates.length" class="book-relink__list" role="listbox" aria-label="Варианты замены">
                <button
                    v-for="candidate in candidates"
                    :key="candidate._uid"
                    type="button"
                    class="book-relink__item"
                    :class="{'is-selected': selectedUid === candidate._uid}"
                    :aria-pressed="selectedUid === candidate._uid ? 'true' : 'false'"
                    :disabled="saving"
                    @click="selectedUid = candidate._uid; error = ''"
                >
                    <span class="book-relink__item-top">
                        <strong>{{ candidate.title || 'Без названия' }}</strong>
                        <span class="book-relink__ext">{{ String(candidate.ext || '').toUpperCase() }}</span>
                    </span>
                    <span v-if="candidate.author" class="book-relink__item-meta">{{ candidate.author }}</span>
                    <span v-if="candidate.series" class="book-relink__item-meta">
                        {{ candidate.series }}<span v-if="candidate.serno"> #{{ candidate.serno }}</span>
                    </span>
                </button>
            </div>
            <div v-if="selectedUid" class="book-relink__confirm">
                <p class="book-relink__hint">
                    Перенесём позицию, закладки, полки, аудио и цели чтения. В другом издании место чтения может немного отличаться.
                </p>
                <q-btn
                    color="primary"
                    unelevated
                    no-caps
                    icon="la la-exchange-alt"
                    label="Перепривязать сюда"
                    :loading="saving"
                    :disable="busy"
                    @click="confirmRelink"
                />
            </div>
        </div>
    </DialogSurface>
</template>

<script setup>
import {computed, getCurrentInstance, inject, ref, watch} from 'vue';
import DialogSurface from '../share/DialogSurface.vue';
import {libraryContextKey} from './libraryContext';
import {bookUid, progress} from './libraryModel';

const props = defineProps({
    modelValue: Boolean,
    book: {type: Object, required: true},
});
const emit = defineEmits(['update:modelValue', 'relinked']);

const library = inject(libraryContextKey);
const root = getCurrentInstance().proxy.$root;

const dialogVisible = computed({
    get: () => props.modelValue,
    set: value => emit('update:modelValue', value),
});

const extOptions = [
    {label: 'FB2 и EPUB', value: ''},
    {label: 'Только FB2', value: 'fb2'},
    {label: 'Только EPUB', value: 'epub'},
];

const titleQuery = ref('');
const authorQuery = ref('');
const extQuery = ref('');
const candidates = ref([]);
const selectedUid = ref('');
const total = ref(0);
const searched = ref(false);
const busy = ref(false);
const saving = ref(false);
const error = ref('');
let requestSeq = 0;

const sourceUid = computed(() => bookUid(props.book));
const percentText = computed(() => {
    const value = progress(props.book);
    return value === null ? '' : `${Math.round(value * 100)}%`;
});

function initialTitle(book) {
    const raw = String(book?.title || '').trim();
    if (!raw || raw === 'Книга недоступна' || raw === 'Без названия')
        return '';
    return raw;
}

function resetAndPrefill() {
    requestSeq++;
    titleQuery.value = initialTitle(props.book);
    authorQuery.value = String(props.book?.author || '').trim();
    const savedExt = String(props.book?.ext || '').trim().toLowerCase();
    extQuery.value = (savedExt === 'fb2' || savedExt === 'epub') ? savedExt : '';
    candidates.value = [];
    selectedUid.value = '';
    total.value = 0;
    searched.value = false;
    busy.value = false;
    saving.value = false;
    error.value = '';
}

watch(() => props.modelValue, visible => {
    if (!visible) return;
    resetAndPrefill();
    if (titleQuery.value || authorQuery.value)
        search();
});

async function search() {
    if (busy.value || saving.value) return;
    if (!titleQuery.value.trim() && !authorQuery.value.trim()) return;
    const seq = ++requestSeq;
    const uid = sourceUid.value;
    busy.value = true;
    error.value = '';
    candidates.value = [];
    selectedUid.value = '';
    searched.value = false;
    try {
        const result = await library.api.searchReaderReplacement(
            titleQuery.value.trim(),
            authorQuery.value.trim(),
            extQuery.value,
        );
        if (seq !== requestSeq || !props.modelValue) return;
        candidates.value = Array.isArray(result.found)
            ? result.found.filter(item => item._uid !== uid)
            : [];
        total.value = Number(result.totalFound) || 0;
        searched.value = true;
    } catch (failure) {
        if (seq === requestSeq)
            error.value = failure.message || 'Не удалось выполнить поиск';
    } finally {
        if (seq === requestSeq)
            busy.value = false;
    }
}

async function resolveBaseRevision(uid) {
    if (typeof props.book?.revision === 'number' && Number.isFinite(props.book.revision))
        return props.book.revision;
    try {
        const state = await library.api.getReaderState(uid, {suppressProfileLogin: true});
        return Number(state?.progress?.revision) || 0;
    } catch {
        return 0;
    }
}

async function confirmRelink() {
    if (saving.value || !selectedUid.value) return;
    const uid = sourceUid.value;
    if (!uid) return;
    saving.value = true;
    error.value = '';
    try {
        const baseRevision = await resolveBaseRevision(uid);
        const result = await library.api.relinkReaderBook(uid, selectedUid.value, baseRevision);
        dialogVisible.value = false;
        emit('relinked', result);
        root.notify?.success('Книга перепривязана: прогресс, закладки и полки перенесены');
    } catch (failure) {
        error.value = failure.message || 'Не удалось перепривязать книгу';
    } finally {
        saving.value = false;
    }
}
</script>

<style scoped>
.book-relink {display: flex; flex-direction: column; gap: 12px;}
.book-relink__title {font-size: 20px; font-weight: 550; margin: 0;}
.book-relink__intro {margin: 0; font-size: 14px; color: var(--app-muted); line-height: 1.5;}
.book-relink__snippet {padding: 10px 12px; border-radius: 10px; background: var(--app-surface-3); color: var(--app-muted); font-size: 13px; line-height: 1.45;}
.book-relink__form {display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px;}
.book-relink__error {color: var(--app-danger); font-size: 13px;}
.book-relink__count {font-size: 13px; color: var(--app-muted);}
.book-relink__list {display: flex; flex-direction: column; gap: 8px; max-height: 300px; overflow-y: auto;}
.book-relink__item {display: flex; flex-direction: column; align-items: stretch; gap: 3px; padding: 10px 12px; border: 1px solid var(--app-border); border-radius: 12px; background: var(--app-surface); color: var(--app-text); font: inherit; text-align: left; cursor: pointer;}
.book-relink__item.is-selected {border-color: var(--app-primary); background: var(--app-surface-2);}
.book-relink__item-top {display: flex; align-items: baseline; justify-content: space-between; gap: 8px;}
.book-relink__ext {font-size: 11px; font-weight: 600; color: var(--app-primary); flex-shrink: 0;}
.book-relink__item-meta {font-size: 12px; color: var(--app-muted);}
.book-relink__confirm {display: flex; flex-direction: column; gap: 10px; padding-top: 6px; border-top: 1px solid var(--app-border);}
.book-relink__hint {margin: 0; font-size: 12px; color: var(--app-muted); line-height: 1.5;}
@media (max-width: 599px) {
    .book-relink__form {grid-template-columns: minmax(0, 1fr);}
}
</style>

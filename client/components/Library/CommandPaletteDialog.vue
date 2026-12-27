<template>
    <q-dialog
        :model-value="modelValue"
        position="top"
        @update:model-value="value => emit('update:modelValue', value)"
    >
        <div class="cmd-palette" role="dialog" aria-label="Быстрый поиск и команды" @keydown="onKeydown">
            <div class="cmd-palette__input-row">
                <q-icon name="la la-search" size="20px" class="cmd-palette__search-icon" />
                <input
                    ref="inputRef"
                    v-model="query"
                    type="search"
                    class="cmd-palette__input"
                    placeholder="Книга, автор, серия, полка, жанр или команда…"
                    aria-label="Поиск по библиотеке и командам"
                    autocomplete="off"
                    spellcheck="false"
                />
                <q-spinner v-if="searching" size="18px" color="primary" />
                <kbd class="cmd-palette__kbd">Esc</kbd>
            </div>

            <div ref="listRef" class="cmd-palette__results" role="listbox">
                <template v-if="flatItems.length">
                    <template v-for="group in groupedItems" :key="group.id">
                        <div class="cmd-palette__group-title">{{ group.label }}</div>
                        <button
                            v-for="item in group.items"
                            :key="item.key"
                            type="button"
                            role="option"
                            :aria-selected="activeKey === item.key"
                            class="cmd-palette__item"
                            :class="{'is-active': activeKey === item.key}"
                            :data-item-key="item.key"
                            @mouseenter="activeIndex = item.flatIndex"
                            @click="execute(item)"
                        >
                            <q-icon :name="item.icon" size="18px" class="cmd-palette__item-icon" />
                            <span class="cmd-palette__item-body">
                                <span class="cmd-palette__item-title">{{ item.title }}</span>
                                <span v-if="item.subtitle" class="cmd-palette__item-sub">{{ item.subtitle }}</span>
                            </span>
                            <span v-if="item.badge" class="cmd-palette__item-badge">{{ item.badge }}</span>
                        </button>
                    </template>
                </template>
                <div v-else class="cmd-palette__empty">
                    Ничего не найдено. Нажмите Enter для поиска в каталоге.
                </div>
            </div>

            <div class="cmd-palette__footer">
                <span><kbd>↑</kbd> <kbd>↓</kbd> выбор</span>
                <span><kbd>Enter</kbd> открыть</span>
                <span><kbd>Esc</kbd> закрыть</span>
            </div>
        </div>
    </q-dialog>
</template>

<script setup>
import {computed, inject, nextTick, ref, watch} from 'vue';
import {useRoute, useRouter} from 'vue-router';
import {libraryContextKey} from './libraryContext';
import {catalogTarget, effectiveCatalogScope} from './catalogSearchModel';
import {bookUid, progressPercent} from './libraryModel';

const props = defineProps({modelValue: Boolean});
const emit = defineEmits(['update:modelValue', 'toggle-dark']);
const library = inject(libraryContextKey);
const router = useRouter();
const route = useRoute();

const inputRef = ref(null);
const listRef = ref(null);
const query = ref('');
const activeIndex = ref(0);
const searching = ref(false);
const remoteGroups = ref([]);
const remoteCorrections = ref([]);
let suggestTimer = null;
let suggestSeq = 0;

const commands = computed(() => [
    {
        key: 'cmd:random',
        title: 'Случайная книга',
        subtitle: 'Подобрать случайную книгу из каталога',
        icon: 'la la-dice',
        keywords: 'случайная книга рандом dice random',
        run: () => library.openRandomBook(),
    },
    {
        key: 'cmd:overview',
        title: 'Обзор',
        subtitle: 'Главная страница библиотеки',
        icon: 'la la-home',
        keywords: 'обзор главная home overview',
        run: () => router.push('/overview'),
    },
    {
        key: 'cmd:catalog',
        title: 'Каталог книг',
        subtitle: 'Поиск и фильтры по всей библиотеке',
        icon: 'la la-search',
        keywords: 'каталог книги поиск catalog books',
        run: () => router.push('/books'),
    },
    {
        key: 'cmd:my-books',
        title: 'Мои книги',
        subtitle: 'История чтения и личные полки',
        icon: 'la la-book',
        keywords: 'мои книги история читаю прочитано my-books',
        run: () => router.push('/my-books'),
    },
    {
        key: 'cmd:authors',
        title: 'Авторы по алфавиту',
        subtitle: 'Алфавитный указатель авторов',
        icon: 'la la-user-edit',
        keywords: 'авторы алфавит authors',
        run: () => router.push('/authors'),
    },
    {
        key: 'cmd:series',
        title: 'Серии по алфавиту',
        subtitle: 'Алфавитный указатель серий',
        icon: 'la la-layer-group',
        keywords: 'серии циклы алфавит series',
        run: () => router.push('/series-index'),
    },
    {
        key: 'cmd:lists',
        title: 'Управление полками',
        subtitle: 'Создать, переименовать или закрепить полки',
        icon: 'la la-bookmark',
        keywords: 'полки списки lists shelves',
        run: () => library.openLists(),
    },
    {
        key: 'cmd:profile',
        title: 'Профиль',
        subtitle: 'Цели чтения, безопасность и настройки аккаунта',
        icon: 'la la-user',
        keywords: 'профиль цели аккаунт profile',
        run: () => router.push('/profile'),
    },
    {
        key: 'cmd:settings',
        title: 'Настройки',
        subtitle: 'Оформление, темы, плотность и сервер',
        icon: 'la la-cog',
        keywords: 'настройки тема оформление settings',
        run: () => library.openSettings(),
    },
    {
        key: 'cmd:theme',
        title: 'Переключить светлую / тёмную тему',
        subtitle: 'Быстрая смена режима оформления',
        icon: 'la la-adjust',
        keywords: 'тема светлая темная dark light theme',
        run: () => emit('toggle-dark'),
    },
]);

function matchesQuery(text, q) {
    if (!q)
        return true;
    return String(text || '').toLowerCase().includes(q);
}

const groupedItems = computed(() => {
    const raw = query.value.trim();
    const q = raw.toLowerCase();
    const scope = effectiveCatalogScope(route.query || {}, library.settings.value, library.config.value);
    const groups = [];

    if (raw.length >= 3) {
        for (const remote of remoteGroups.value) {
            if (!Array.isArray(remote.items) || !remote.items.length)
                continue;
            const kind = remote.kind;
            const label = kind === 'title' ? 'Книги' : kind === 'author' ? 'Авторы' : 'Серии';
            const icon = kind === 'title' ? 'la la-book' : kind === 'author' ? 'la la-user' : 'la la-layer-group';
            groups.push({
                id: `remote:${kind}`,
                label,
                items: remote.items.slice(0, 5).map((entry, idx) => ({
                    key: `remote:${kind}:${idx}:${entry.name}`,
                    title: entry.name,
                    subtitle: kind === 'title' && entry.book ? (entry.book.author || '') : (entry.count ? `Книг: ${entry.count}` : ''),
                    badge: kind === 'title' && entry.book?.ext ? String(entry.book.ext).toUpperCase() : '',
                    icon,
                    run: () => {
                        if (kind === 'title' && entry.book)
                            library.openCard(entry.book);
                        else if (kind === 'author')
                            router.push(catalogTarget('/author-details', {name: entry.name}, scope));
                        else if (kind === 'series')
                            router.push(catalogTarget('/series-details', {name: entry.name}, scope));
                    },
                })),
            });
        }
        if (remoteCorrections.value.length) {
            groups.push({
                id: 'remote:corrections',
                label: 'Возможно, вы искали',
                items: remoteCorrections.value.map((entry, idx) => ({
                    key: `corr:${idx}:${entry.query}`,
                    title: entry.query,
                    subtitle: entry.kind === 'author' ? 'Автор' : entry.kind === 'series' ? 'Серия' : 'Название',
                    icon: 'la la-magic',
                    run: () => {query.value = entry.query;},
                    keepOpen: true,
                })),
            });
        }
    }

    const readingItems = (library.state.reading?.items || [])
        .filter((item) => matchesQuery(`${item.title || ''} ${item.author || ''}`, q))
        .slice(0, q ? 4 : 3)
        .map((item) => ({
            key: `reading:${bookUid(item)}`,
            title: item.title || 'Без названия',
            subtitle: item.author || 'Сейчас читаю',
            badge: Number.isFinite(Number(item.percent)) ? `${progressPercent(item.percent)}%` : '',
            icon: 'la la-book-open',
            run: () => library.openBook(item),
        }));
    if (readingItems.length)
        groups.push({id: 'reading', label: 'Сейчас читаю', items: readingItems});

    const shelves = (library.state.lists || [])
        .filter((list) => matchesQuery(list.name, q))
        .slice(0, q ? 5 : 4)
        .map((list) => ({
            key: `shelf:${list.id}`,
            title: list.name,
            subtitle: 'Личная полка',
            badge: list.bookCount != null ? String(list.bookCount) : '',
            icon: 'la la-bookmark',
            run: () => router.push({path: '/my-books', query: {list: list.id}}),
        }));
    if (shelves.length)
        groups.push({id: 'shelves', label: 'Полки', items: shelves});

    if (q.length >= 2 && library.genreMap.value instanceof Map) {
        const genres = Array.from(library.genreMap.value.entries())
            .filter(([code, label]) => matchesQuery(`${label} ${code}`, q))
            .slice(0, 5)
            .map(([code, label]) => ({
                key: `genre:${code}`,
                title: label,
                subtitle: 'Жанр',
                badge: code,
                icon: 'la la-tags',
                run: () => router.push(catalogTarget('/books', {genre: code}, scope)),
            }));
        if (genres.length)
            groups.push({id: 'genres', label: 'Жанры', items: genres});
    }

    const matchingCommands = commands.value
        .filter((cmd) => matchesQuery(`${cmd.title} ${cmd.subtitle} ${cmd.keywords}`, q))
        .slice(0, q ? 6 : 8);
    if (matchingCommands.length)
        groups.push({id: 'commands', label: 'Команды и разделы', items: matchingCommands});

    if (raw) {
        groups.push({
            id: 'search-all',
            label: 'Поиск по каталогу',
            items: [{
                key: `search:${raw}`,
                title: `Искать «${raw}» во всём каталоге`,
                subtitle: 'Перейти к полному поиску по названиям',
                icon: 'la la-arrow-right',
                run: () => router.push(catalogTarget('/books', {title: raw}, scope)),
            }],
        });
    }

    let index = 0;
    return groups.map((group) => ({
        ...group,
        items: group.items.map((item) => ({...item, flatIndex: index++})),
    }));
});

const flatItems = computed(() => groupedItems.value.flatMap((group) => group.items));
const activeKey = computed(() => flatItems.value[activeIndex.value]?.key || '');

watch(flatItems, (items) => {
    if (!items.length)
        activeIndex.value = 0;
    else if (activeIndex.value >= items.length)
        activeIndex.value = 0;
});

watch(query, (value) => {
    clearTimeout(suggestTimer);
    const trimmed = String(value || '').trim();
    remoteGroups.value = [];
    remoteCorrections.value = [];
    activeIndex.value = 0;
    if (trimmed.length < 3 || !props.modelValue) {
        suggestSeq++;
        searching.value = false;
        return;
    }
    const seq = ++suggestSeq;
    searching.value = true;
    suggestTimer = setTimeout(async() => {
        try {
            const scope = effectiveCatalogScope(route.query || {}, library.settings.value, library.config.value);
            const result = await library.api.catalogSuggest({query: trimmed, kind: '', filters: scope});
            if (seq !== suggestSeq || !props.modelValue)
                return;
            remoteGroups.value = Array.isArray(result?.groups) ? result.groups : [];
            remoteCorrections.value = Array.isArray(result?.corrections) ? result.corrections : [];
        } catch {
            if (seq === suggestSeq) {
                remoteGroups.value = [];
                remoteCorrections.value = [];
            }
        } finally {
            if (seq === suggestSeq)
                searching.value = false;
        }
    }, 180);
});

watch(() => props.modelValue, (visible) => {
    if (visible) {
        query.value = '';
        activeIndex.value = 0;
        remoteGroups.value = [];
        remoteCorrections.value = [];
        library.ensureGenres().catch(() => {});
        nextTick(() => inputRef.value?.focus());
    } else {
        clearTimeout(suggestTimer);
        suggestSeq++;
        searching.value = false;
    }
});

function execute(item) {
    if (!item)
        return;
    if (!item.keepOpen)
        emit('update:modelValue', false);
    item.run?.();
}

function scrollActiveIntoView() {
    nextTick(() => {
        const container = listRef.value;
        if (!container)
            return;
        const active = container.querySelector('.cmd-palette__item.is-active');
        if (active && active.scrollIntoView)
            active.scrollIntoView({block: 'nearest'});
    });
}

function onKeydown(event) {
    if (event.key === 'Escape') {
        event.preventDefault();
        emit('update:modelValue', false);
        return;
    }
    const total = flatItems.value.length;
    if (!total)
        return;
    if (event.key === 'ArrowDown') {
        event.preventDefault();
        activeIndex.value = (activeIndex.value + 1) % total;
        scrollActiveIntoView();
    } else if (event.key === 'ArrowUp') {
        event.preventDefault();
        activeIndex.value = (activeIndex.value - 1 + total) % total;
        scrollActiveIntoView();
    } else if (event.key === 'Enter') {
        event.preventDefault();
        execute(flatItems.value[activeIndex.value]);
    }
}
</script>

<style scoped>
.cmd-palette {
    width: min(620px, calc(100vw - 24px));
    margin-top: min(10vh, 72px);
    background: var(--app-surface);
    color: var(--app-text);
    border: 1px solid var(--app-border);
    border-radius: 16px;
    box-shadow: 0 22px 60px rgba(0, 0, 0, 0.32);
    overflow: hidden;
    display: flex;
    flex-direction: column;
}

.cmd-palette__input-row {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 12px 16px;
    border-bottom: 1px solid var(--app-border);
}

.cmd-palette__search-icon {
    color: var(--app-muted);
    flex-shrink: 0;
}

.cmd-palette__input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: 0;
    background: transparent;
    color: var(--app-text);
    font: inherit;
    font-size: 15px;
}

.cmd-palette__kbd {
    font-family: inherit;
    font-size: 11px;
    padding: 2px 6px;
    border-radius: 6px;
    border: 1px solid var(--app-border);
    color: var(--app-muted);
    background: var(--app-surface-2);
}

.cmd-palette__results {
    max-height: min(60vh, 440px);
    overflow-y: auto;
    padding: 8px;
}

.cmd-palette__group-title {
    font-size: 11px;
    font-weight: 700;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--app-muted);
    padding: 8px 10px 4px;
}

.cmd-palette__item {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 9px 10px;
    border: 0;
    border-radius: 10px;
    background: transparent;
    color: var(--app-text);
    font: inherit;
    text-align: left;
    cursor: pointer;
}

.cmd-palette__item.is-active {
    background: var(--app-surface-2);
    color: var(--app-primary);
}

.cmd-palette__item-icon {
    flex-shrink: 0;
    opacity: 0.8;
}

.cmd-palette__item-body {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
}

.cmd-palette__item-title {
    font-size: 14px;
    font-weight: 500;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
}

.cmd-palette__item-sub {
    font-size: 12px;
    color: var(--app-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
}

.cmd-palette__item-badge {
    font-size: 11px;
    padding: 2px 7px;
    border-radius: 999px;
    background: var(--app-surface-3);
    color: var(--app-muted);
    flex-shrink: 0;
}

.cmd-palette__empty {
    padding: 26px 16px;
    text-align: center;
    color: var(--app-muted);
    font-size: 14px;
}

.cmd-palette__footer {
    display: flex;
    align-items: center;
    gap: 14px;
    padding: 8px 14px;
    border-top: 1px solid var(--app-border);
    font-size: 11px;
    color: var(--app-muted);
}

.cmd-palette__footer kbd {
    font-family: inherit;
    padding: 1px 5px;
    border-radius: 4px;
    border: 1px solid var(--app-border);
    background: var(--app-surface-2);
}
</style>

<template>
    <div class="library-shell" :class="{'library-shell--active': enabled}">
        <template v-if="enabled">
            <header class="library-shell__header">
                <RouterLink to="/overview" class="library-brand" aria-label="INPX Web — обзор">
                    <img class="library-brand__mark" :src="`${config.rootPathStatic || ''}/shelves-icon.svg`" width="34" height="34" alt="" />
                    <span>INPX <strong>Web</strong></span>
                </RouterLink>
                <span class="library-shell__collection" :title="collection">{{ collection }}</span>
                <div class="library-shell__header-actions">
                    <button
                        type="button"
                        class="library-shell__quick-search"
                        aria-label="Быстрый поиск и команды (Ctrl+K)"
                        @click="commandPaletteVisible = true"
                    >
                        <q-icon name="la la-search" size="18px" aria-hidden="true" />
                        <span>Поиск</span>
                        <kbd>Ctrl+K</kbd>
                    </button>
                    <q-btn flat round icon="la la-dice" class="library-shell__random-btn" aria-label="Случайная книга" @click="openRandomBook()">
                        <q-tooltip :delay="400">Случайная книга</q-tooltip>
                    </q-btn>
                    <q-btn flat round icon="la la-headphones" aria-label="Открыть аудиоплеер" @click="root.globalAudio.show()">
                        <q-tooltip :delay="400">Аудиоплеер</q-tooltip>
                    </q-btn>
                    <q-btn v-if="showNews" flat round icon="la la-bell" class="library-shell__news" :class="{'has-news': bellCount > 0}" @click="openNews"
                        :aria-label="bellCount ? 'Уведомления: непросмотренных — ' + bellCount : 'Уведомления'">
                        <span v-if="bellCount > 0" class="library-shell__news-count" aria-hidden="true">{{ bellCount > 99 ? '99+' : bellCount }}</span>
                        <q-tooltip :delay="400">Уведомления</q-tooltip>
                    </q-btn>
                    <AppConnection class="library-shell__app-mobile" :root-path="config.rootPathStatic || ''" />
                    <q-btn flat round :icon="isDark ? 'la la-sun' : 'la la-moon'"
                        :aria-label="isDark ? 'Включить светлую тему' : 'Включить тёмную тему'"
                        @click="toggleDarkTheme" />
                    <q-btn flat round icon="la la-cog" aria-label="Настройки библиотеки" @click="settingsVisible = true" />
                </div>
            </header>
            <nav class="library-shell__nav" aria-label="Разделы библиотеки">
                <RouterLink v-for="item in navigation" :key="item.id" :to="item.to" :aria-current="activeSection === item.id ? 'page' : undefined"
                    class="library-nav-link" :class="{'is-active': activeSection === item.id}">
                    <span class="library-nav-link__icon"><q-icon :name="item.icon" size="25px" aria-hidden="true" /></span>
                    <span>{{ item.label }}</span>
                </RouterLink>
                <div class="library-shell__nav-footer">
                    <AppConnection v-if="settings.showAppPromo !== false" class="library-shell__app-promo" variant="sidebar" :root-path="config.rootPathStatic || ''" @hide-promo="store.commit('setSettings', {showAppPromo:false})" />
                    <RouterLink to="/profile" class="library-shell__nav-bottom" aria-label="Открыть мой профиль">
                    <span class="library-shell__profile-initial">{{ profileName.slice(0, 1).toUpperCase() }}</span>
                    <div>
                        <div class="library-shell__profile-row">
                            <strong>{{ profileName }}</strong>
                            <span v-if="profileBadge" class="library-shell__profile-badge" :class="`library-shell__profile-badge--${profileBadge.kind}`">{{ profileBadge.label }}</span>
                        </div>
                        <small>{{ profileSubtitle }}</small>
                    </div>
                    </RouterLink>
                </div>
            </nav>
        </template>
        <div :class="enabled ? 'library-shell__main' : 'library-shell__passthrough'"><slot /></div>

        <template v-if="enabled">
            <SettingsDialog v-if="settingsVisible" v-model="settingsVisible" @open-library-tasks="libraryTools.openTasks()" />
            <UserProfilesDialog v-if="profilesVisible" v-model="profilesVisible" :initial-tab="initialProfileTab" />
            <ReadingListsDialog v-if="listsVisible" v-model="listsVisible" :book="listsBook" @shelves-changed="shelvesChanged" />
            <BookInfoDialog v-if="detailsVisible" :model-value="detailsVisible" :back-to-book="returnToActions" :book-info="details" :genre-map="genreMap" @update:model-value="detailsVisibilityChanged" @navigate="navigateFromBook" />
            <BookActionsDialog v-if="actionsVisible || returnToActions" v-model="actionsVisible" :book="actionsBook" :genre-map="genreMap" @navigate="navigateFromBook" @details="book => openDetails(book, true)" @list-event="bookActionEvent" @updated="repository.invalidatePinnedShelves(); repository.loadReading(true)" />
            <NotificationInbox v-if="inboxOpen && showNews" :key="state.revision" :book-count="favoriteCount || 0"
                @audio="root.globalAudio.openPrepared($event)"
                @close="inboxOpen = false" @count="noticeCount = $event" @favorites="openFavoriteNews" @settings="inboxOpen = false; settingsVisible = true" />
            <CommandPaletteDialog v-model="commandPaletteVisible" @toggle-dark="toggleDarkTheme" />
            <RandomBookDialog v-if="randomBookVisible" v-model="randomBookVisible" :initial-filters="randomBookFilters" />
            <LibraryTools ref="libraryTools" @follow-count="setFavoriteCount" />
        </template>
    </div>
</template>

<script setup>
import {computed, ref, reactive, watch, provide, getCurrentInstance, defineAsyncComponent, onMounted, onBeforeUnmount} from 'vue';
import {useStore} from 'vuex';
import {useRoute, useRouter} from 'vue-router';
import {useQuasar} from 'quasar';
import './librarySurfaces.css';
import {libraryContextKey} from './libraryContext';
import {LibraryRepository, emptyState} from './libraryRepository';
import {createReaderThemeSync} from '../Api/readerThemeSync';
import {catalogTarget} from './catalogSearchModel';
import {bookUid, readable, progress, catalogRoutes, genreMapFromTree} from './libraryModel';
import profileGenreFilter from '../../../shared/ProfileGenreFilter';
import uiThemes from '../../../shared/UiThemes';
import AppConnection from '../Search/AppConnection.vue';

const SettingsDialog = defineAsyncComponent(() => import('../Search/SettingsDialog/SettingsDialog.vue'));
const UserProfilesDialog = defineAsyncComponent(() => import('../Search/UserProfilesDialog/UserProfilesDialog.vue'));
const ReadingListsDialog = defineAsyncComponent(() => import('../Search/ReadingListsDialog/ReadingListsDialog.vue'));
const BookInfoDialog = defineAsyncComponent(() => import('../Search/BookInfoDialog/BookInfoDialog.vue'));
const LibraryTools = defineAsyncComponent(() => import('../Search/LibraryTools.vue'));
const BookActionsDialog = defineAsyncComponent(() => import('./BookActionsDialog.vue'));
const CommandPaletteDialog = defineAsyncComponent(() => import('./CommandPaletteDialog.vue'));
const NotificationInbox = defineAsyncComponent(() => import('./NotificationInbox.vue'));
const RandomBookDialog = defineAsyncComponent(() => import('./RandomBookDialog.vue'));
const props = defineProps({enabled: Boolean});
const store = useStore(), route = useRoute(), router = useRouter(), $q = useQuasar();
const root = getCurrentInstance().proxy.$root;
const config = computed(() => store.state.config), settings = computed(() => store.state.settings);
const isDark = computed(() => $q.dark.isActive);
const state = reactive(emptyState());
const repository = new LibraryRepository(root.api, patch => Object.assign(state, patch));
const favoriteCount = ref(null), noticeCount = ref(0), inboxOpen = ref(false);
const hasInbox = computed(() => config.value.clientApi?.features?.includes('notificationInbox'));
const bellCount = computed(() => (favoriteCount.value || 0) + noticeCount.value);
function openNews() {
    if (hasInbox.value) inboxOpen.value = true;
    else openFavoriteNews();
}
function openFavoriteNews() {
    inboxOpen.value = false;
    router.push({path:'/my-books', query:{view:'favorites'}});
}
const showNews = computed(() => props.enabled && config.value.profileAuthorized && !state.locked && !state.readingLoginRequired
    && config.value.clientApi?.features?.includes('libraryFollowNews'));
let countRequest = 0;
function setFavoriteCount(count) {
    countRequest++;
    favoriteCount.value = showNews.value ? count : null;
}
async function refreshFavoriteCount() {
    if (!showNews.value || document.hidden) return;
    const request = ++countRequest, revision = state.revision;
    try {
        const [news, inbox] = await Promise.allSettled([
            root.api.getLibraryFollows({autoRefresh:true, offset:0, limit:0}, {suppressProfileLogin:true}),
            hasInbox.value ? root.api.notifications('list',{},true) : null,
        ]);
        if (request !== countRequest || revision !== state.revision) return;
        if (news.status === 'fulfilled') favoriteCount.value = Number(news.value.unseenCount) || 0;
        if (inbox.status === 'fulfilled') noticeCount.value = Number(inbox.value?.notificationCount) || 0;
    } catch {
        if (request === countRequest) setFavoriteCount(null);
    }
}
const lastCatalog = ref('/books');
const settingsVisible = ref(false), profilesVisible = ref(false), listsVisible = ref(false), detailsVisible = ref(false);
const initialProfileTab = ref('reading');
const details = ref({}), listsBook = ref(null), genreMap = ref(new Map()), libraryTools = ref(null);
const actionsVisible = ref(false), actionsBook = ref({}), returnToActions = ref(false);
const commandPaletteVisible = ref(false), randomBookVisible = ref(false), randomBookFilters = ref({});
let detailRequest = 0;
let genreRequest = null;
let catalogOptions = null;
const profileName = computed(() => config.value.profileAuthorized ? config.value.currentUserProfile?.name || 'Мой профиль' : 'Гость');
const profileBadge = computed(() => profileGenreFilter.badge(config.value.currentUserProfile?.genreFilter));
const profileSubtitle = computed(() => {
    if (!config.value.profileAuthorized) return 'Вы не вошли в профиль';
    if (profileBadge.value?.kind === 'child') return 'Детский профиль';
    if (profileBadge.value) return 'Фильтр жанров';
    return 'Личная библиотека';
});
const collection = computed(() => String(config.value.dbConfig?.inpxInfo?.collection || 'Ваша библиотека').split('\n')[0]);
const activeSection = computed(() => route.path === '/overview' ? 'overview' : route.path === '/my-books' ? 'books' : route.path === '/profile' ? 'profile' : 'catalog');
const navigation = computed(() => [
    {id: 'overview', label: 'Обзор', icon: 'la la-home', to: '/overview'},
    {id: 'catalog', label: 'Каталог', icon: 'la la-search', to: lastCatalog.value},
    {id: 'books', label: 'Мои книги', icon: 'la la-book', to: '/my-books'},
    {id: 'profile', label: 'Профиль', icon: 'la la-user', to: '/profile'},
]);
watch(() => route.fullPath, () => {
    if (catalogRoutes.has(route.path))
        lastCatalog.value = route.path === '/' && !Object.keys(route.query || {}).length ? '/books' : route.fullPath;
    const trackedSection = (route.path === '/overview' || route.path === '/my-books' || route.path === '/profile')
        ? route.path
        : (catalogRoutes.has(route.path) ? '/books' : '');
    if (trackedSection && settings.value.lastSection !== trackedSection)
        store.commit('setSettings', {lastSection: trackedSection});
    settingsVisible.value = false;
    profilesVisible.value = false;
    listsVisible.value = false;
    detailsVisible.value = false;
    actionsVisible.value = false;
    commandPaletteVisible.value = false;
    returnToActions.value = false;
}, {immediate: true});
watch([config, settings], () => {
    const previous = repository.epoch;
    const previousDiscoveryKey = repository.discoveryKey;
    repository.setContext(config.value, settings.value);
    if (previous === repository.epoch && previousDiscoveryKey !== repository.discoveryKey && config.value.version
        && props.enabled && route.path === '/overview')
        repository.loadHome();
    if (previous !== repository.epoch) {
        detailsVisible.value = false;
        listsVisible.value = false;
        actionsVisible.value = false;
        returnToActions.value = false;
        details.value = {};
        genreMap.value = new Map();
        genreRequest = null;
        catalogOptions = null;
        randomBookVisible.value = false;
        detailRequest++;
    }
}, {immediate: true});
watch(listsVisible, (visible, previous) => {
    if (!visible && previous && props.enabled) repository.loadReading(true);
});
watch([showNews, () => state.revision], ([enabled], _, cleanup) => {
    setFavoriteCount(null);
    noticeCount.value = 0;
    inboxOpen.value = false;
    if (!enabled) return;
    refreshFavoriteCount();
    const timer = setInterval(refreshFavoriteCount, 5 * 60 * 1000);
    document.addEventListener('visibilitychange', refreshFavoriteCount);
    cleanup(() => {
        countRequest++;
        clearInterval(timer);
        document.removeEventListener('visibilitychange', refreshFavoriteCount);
    });
}, {immediate:true});
watch([() => config.value.profileAuthorized, () => config.value.clientApi?.features?.includes('readerEvents'),
    () => config.value.currentUserProfile?.id, () => config.value.currentUserProfile?.anonymousProfile,
    () => settings.value.currentUserId, () => settings.value.profileAccessToken, () => settings.value.accessToken,
    () => config.value.profileBoundId, () => root.api?.profileSigningOut], ([authorized, supported, userId, anonymous, selected], _, cleanup) => {
    const api = root.api;
    if (!authorized || !api || api.profileSigningOut || (selected && selected !== userId)) return;
    const sync = userId && !anonymous ? createReaderThemeSync(userId,
        config.value.currentUserProfile.readerPreferences?.followAppTheme,
        async(id, signal) => {
            const stamp = api.uiSync?.snapshot();
            const config = await api.getConfig(id, {signal, suppressProfileLogin:true, suppressAccessLogin:true});
            if (!signal.aborted) api.uiSync?.receive(config, stamp);
            return config;
        },
        value => store.commit('setProfileFollowAppTheme', {userId, value})) : null;
    api.readerThemeSync = sync;
    const resume = () => {if (!document.hidden) sync?.refresh();};
    document.addEventListener('visibilitychange', resume);
    window.addEventListener('pageshow', resume);
    window.addEventListener('online', resume);
    let timer;
    const refreshLibrary = () => {
        if (!props.enabled || timer) return;
        timer = setTimeout(() => {
            timer = null;
            if (!props.enabled) return;
            repository.refreshReading();
            if (route.path === '/overview') repository.loadPinnedShelves(true);
        }, 100);
    };
    // Keep the same subscription in an open book. Refresh shelves on return,
    // including progress this socket saved itself and won't get notified about.
    const stopLayout = supported ? watch(() => props.enabled, refreshLibrary) : null;
    const dispose = supported && api.watchReaderEvents ? api.watchReaderEvents(event => {
        if (!event?.bookUid) sync?.refresh();
        refreshLibrary();
    }, () => {
        clearTimeout(timer);
        if (props.enabled) repository.requireLogin('reading');
        api.updateConfig({skipProfileLogin:true});
    }) : null;
    cleanup(() => {
        clearTimeout(timer);
        stopLayout?.();
        dispose?.();
        sync?.dispose();
        api.readerThemeSync = null;
        document.removeEventListener('visibilitychange', resume);
        window.removeEventListener('pageshow', resume);
        window.removeEventListener('online', resume);
    });
}, {immediate:true, flush:'sync'});
watch(() => props.enabled, enabled => {
    if (!enabled) {settingsVisible.value = false; profilesVisible.value = false; detailsVisible.value = false; listsVisible.value = false; actionsVisible.value = false; commandPaletteVisible.value = false; randomBookVisible.value = false; returnToActions.value = false;}
});
function onGlobalKeydown(event) {
    if (!props.enabled || !event || route.path.startsWith('/reader'))
        return;
    if ((event.ctrlKey || event.metaKey) && !event.altKey && String(event.key || '').toLowerCase() === 'k') {
        event.preventDefault();
        commandPaletteVisible.value = !commandPaletteVisible.value;
    }
}
onMounted(() => window.addEventListener('keydown', onGlobalKeydown));
onBeforeUnmount(() => window.removeEventListener('keydown', onGlobalKeydown));
function openRandomBook(filters = {}) {
    randomBookFilters.value = filters && typeof filters === 'object' ? {...filters} : {};
    randomBookVisible.value = true;
}

function toggleDarkTheme() {
    const nextDark = !isDark.value;
    store.commit('setSettings', {darkTheme: nextDark, themeMode: nextDark ? 'dark' : 'light'});
}
function openBook(book) {
    if (readable(book, config.value)) router.push({path: '/reader', query: {bookUid: bookUid(book)}});
    else openActions(book);
}
function openActions(book) {
    returnToActions.value = false;
    ensureGenres().catch(() => {});
    actionsBook.value = {...book, _uid: bookUid(book),
        _readerProgress: book._readerProgress || (progress(book) === null ? undefined : {percent: progress(book), started: true})};
    actionsVisible.value = true;
}
function openCard(book) {
    const action = uiThemes.normalizeBookClickAction(settings.value.bookClickAction);
    if (action === 'details') {
        openDetails(book, false);
        return;
    }
    if (action === 'reader') {
        openBook(book);
        return;
    }
    openActions(book);
}
function cardLabel(book) {
    const opensReader = settings.value.bookClickAction === 'reader' && readable(book, config.value);
    return (opensReader ? 'Читать: ' : 'Открыть карточку: ') + (book.title || 'Без названия');
}
function detailsVisibilityChanged(visible) {
    detailsVisible.value = visible;
    if (!visible && returnToActions.value) {
        actionsVisible.value = props.enabled;
        returnToActions.value = false;
    }
}
async function openDetails(book, fromActions = false) {
    returnToActions.value = fromActions;
    actionsVisible.value = false;
    ensureGenres().catch(() => {});
    const request = ++detailRequest, epoch = repository.epoch;
    const record = {...book, _uid: bookUid(book)};
    details.value = {book: record, loading: true};
    detailsVisible.value = true;
    try {
        if (!record._uid || record.discoveryMissingLocal) {
            details.value = {book: record};
            return;
        }
        const result = await root.api.getBookCard(record._uid);
        if (request === detailRequest && epoch === repository.epoch && detailsVisible.value)
            details.value = result.bookInfo || {book: record};
    } catch (error) {
        if (request !== detailRequest || epoch !== repository.epoch || !detailsVisible.value) return;
        details.value = {book: record};
        root.stdDialog.alert(error.message, 'Не удалось загрузить карточку');
    }
}
async function ensureGenres() {
    if (catalogOptions) return catalogOptions;
    if (genreRequest) return genreRequest;
    const epoch = repository.epoch;
    genreRequest = (async() => {
        try {
            const result = await root.api.getGenreTree();
            if (epoch !== repository.epoch) return;
            genreMap.value = genreMapFromTree(result.genreTree || []);
            catalogOptions = {langList: result.langList || [], extList: result.extList || []};
            return catalogOptions;
        } finally {if (epoch === repository.epoch) genreRequest = null;}
    })();
    return genreRequest;
}
async function navigateFromBook({type, value}) {
    if (type === 'genreName' && value) {
        const epoch = repository.epoch;
        try {await ensureGenres();} catch (error) {root.stdDialog.alert(error.message, 'Не удалось открыть жанр'); return;}
        if (epoch !== repository.epoch) return;
        const name = String(value).trim().toLowerCase();
        value = Array.from(genreMap.value).find(([code, label]) => code.toLowerCase() === name || label.trim().toLowerCase() === name)?.[0]
            || (/^[a-z0-9_-]+$/.test(name) ? name : '');
        type = 'genre';
    }
    const fields = {author: 'author', series: 'series', title: 'title', keyword: 'keywords', genre: 'genre'};
    if (!fields[type] || !value) return;
    returnToActions.value = false;
    detailsVisible.value = false;
    if (type === 'author' || type === 'series') {
        router.push(catalogTarget(`/${type}-details`, {name:value}, route.query)); return;
    }
    router.push(catalogTarget(['keyword', 'genre'].includes(type) ? '/books' : `/${type}`, {[fields[type]]: `${type === 'genre' ? '' : type === 'keyword' ? '*' : '='}${value}`}, route.query));
}
function bookActionEvent(event) {
    if (event.action === 'manageReadingLists') {listsBook.value = event.book; listsVisible.value = true;}
}
function shelvesChanged() {
    repository.invalidatePinnedShelves();
    if (route.path === '/overview') repository.loadPinnedShelves();
}
async function login() {
    try {await root.api.showProfileLoginDialog('', {required: false}); await root.api.updateConfig();}
    catch (error) {root.stdDialog.alert(error.message, 'Вход в профиль');}
}
provide(libraryContextKey, {state, repository, config, settings, genreMap, ensureGenres, api: root.api, openBook, openDetails, openActions, openCard, cardLabel, login,
    favoriteCount, setFavoriteCount, refreshFavoriteCount,
    openSettings: () => {settingsVisible.value = true;},
    openProfiles: (tab = 'reading') => {initialProfileTab.value = tab; profilesVisible.value = true;},
    openLists: book => {listsBook.value = book ? {...book, _uid: bookUid(book)} : null; listsVisible.value = true;},
    openFollows: () => libraryTools.value?.openFollows(),
    openCommandPalette: () => {commandPaletteVisible.value = true;},
    openRandomBook,
});
</script>

<style>
body[data-catalog-appearance="shelves"] {
    --app-bg: #f1f6f6; --app-surface: #ffffff; --app-surface-2: #d7eeea; --app-surface-3: #e8f0f0;
    --app-text: #183236; --app-muted: #52696d; --app-border: #d6e3e3; --app-primary: #00796f;
    --app-link: #00796f; --app-secondary: #00796f; --library-on-primary: #ffffff; --library-hero: #d7eeea; --library-on-hero: #005148;
    --q-primary: #00796f;
}
body.body--dark[data-catalog-appearance="shelves"] {
    --app-bg: #101d23; --app-surface: #192a32; --app-surface-2: #193f40; --app-surface-3: #20353c;
    --app-text: #e3eff0; --app-muted: #abc0c5; --app-border: #334a53; --app-primary: #6bdac9;
    --app-link: #6bdac9; --app-secondary: #6bdac9; --library-on-primary: #00382f; --library-hero: #193f40; --library-on-hero: #b4f1e5;
    --q-primary: #6bdac9;
}
body[data-catalog-appearance="shelves"] .q-btn.bg-primary {color: var(--library-on-primary) !important; background: var(--app-primary) !important;}
.library-page {height: 100%; overflow-y: auto; overflow-x: hidden; padding: 24px 32px 36px; scrollbar-color: var(--app-border) transparent;}
.library-page__body {width: 100%; margin: 0;}
.library-page h1 {font-size: 28px; font-weight: 550; line-height: 1.3; letter-spacing: -.035em; margin: 0;}
.library-page__subtitle {color: var(--app-muted); margin: 8px 0 28px; line-height: 1.6;}
.library-empty {padding: 30px; border: 1px solid var(--app-border); border-radius: 20px; color: var(--app-muted); line-height: 1.7;}
.library-empty h2 {font-size: 20px; font-weight: 550; line-height: 1.4; color: var(--app-text); margin: 8px 0;}
.library-empty .q-btn {margin-top: 14px;}
.library-notice {display: flex; align-items: center; flex-wrap: wrap; gap: 10px; color: var(--app-muted); padding: 12px 0; font-size: 13px;}
.library-notice[role="alert"] {color: var(--app-danger);}
.library-page button:focus-visible, .library-page a:focus-visible {outline: 3px solid var(--app-primary); outline-offset: 3px;}
@media (max-width: 899px) {.library-page {padding: 24px;}}
@media (max-width: 599px) {.library-page {padding: 18px 16px 28px;} .library-page h1 {font-size: 25px;} .library-empty {padding: 22px;}}
</style>

<style scoped>
.library-shell {height: 100%; min-width: 0;}
.library-shell__passthrough {height: 100%;}
.library-shell--active {display: grid; grid-template: 'header header' 64px 'nav main' minmax(0, 1fr) / 204px minmax(0, 1fr); background: var(--app-bg); color: var(--app-text);}
.library-shell__header {grid-area: header; display: flex; align-items: center; gap: 28px; padding: 0 28px; border-bottom: 1px solid var(--app-border);}
.library-brand {display: flex; align-items: center; gap: 10px; color: var(--app-text); text-decoration: none; white-space: nowrap; font-size: 22px; letter-spacing: -.04em;}
.library-brand strong {font-weight: 500;}
.library-brand__mark {display: block; width: 34px; height: 34px;}
.library-shell__collection {color: var(--app-muted); font-size: 13px; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; flex: 1;}
.library-shell__header-actions {display: flex; align-items: center; margin-left: auto; gap: 6px;}
.library-shell__header-actions .q-btn {color: var(--app-text);}
.library-shell__news {width: 42px; margin-inline: 2px;}
.library-shell__news.has-news :deep(.q-icon) {transform: translate(-3px, 2px);}
.library-shell__news-count {position: absolute; inset-block-start: -4px; inset-inline-end: 3px; min-width: 16px; padding: 0 4px; border-radius: 9px; background: var(--app-primary); color: var(--library-on-primary); box-shadow: 0 0 0 2px var(--app-bg); font-size: 10px; font-weight: 700; line-height: 16px; text-align: center; pointer-events: none;}
.library-shell__quick-search {display: inline-flex; align-items: center; gap: 8px; height: 36px; padding: 0 12px; border-radius: 10px; border: 1px solid var(--app-border); background: var(--app-surface); color: var(--app-muted); font: inherit; font-size: 13px; cursor: pointer; white-space: nowrap;}
.library-shell__quick-search:hover {border-color: var(--app-primary); color: var(--app-text);}
.library-shell__quick-search kbd {font-family: inherit; font-size: 11px; padding: 1px 5px; border-radius: 5px; border: 1px solid var(--app-border); background: var(--app-surface-2); color: var(--app-muted);}
.library-shell__nav {grid-area: nav; display: flex; flex-direction: column; gap: 8px; min-height: 0; overflow-y: auto; padding: 26px 16px 22px; border-right: 1px solid var(--app-border); scrollbar-width: thin; scrollbar-color: var(--app-border) transparent;}
.library-nav-link {display: flex; gap: 12px; align-items: center; min-height: 52px; border-radius: 15px; padding: 0 16px; color: var(--app-muted); font-size: 14px; text-decoration: none; font-weight: 500;}
.library-nav-link.is-active {background: var(--app-surface-2); color: var(--app-primary);}
.library-nav-link:focus-visible {outline: 3px solid var(--app-primary); outline-offset: 2px;}
.library-shell__main {grid-area: main; min-width: 0; min-height: 0; overflow: hidden;}
.library-shell__nav-footer {margin-top: auto; padding-top: 20px; flex-shrink: 0;}
.library-shell__nav-bottom {display: flex; gap: 10px; align-items: center; padding: 12px 4px; margin-top: 8px; min-width: 0; border-radius: 14px; color: var(--app-text); text-decoration: none;}
.library-shell__header-actions .library-shell__app-mobile {display: none;}
.library-shell__nav-bottom:hover {background: var(--app-surface-3);}
.library-shell__nav-bottom:focus-visible {outline: 2px solid var(--app-primary); outline-offset: 2px;}
.library-shell__profile-initial {display: grid; place-items: center; background: var(--app-surface-2); border-radius: 11px; width: 34px; height: 34px; color: var(--app-primary); flex-shrink: 0; font-weight: 600;}
.library-shell__nav-bottom > div {min-width: 0; flex: 1;}
.library-shell__profile-row {display: flex; align-items: center; gap: 5px; flex-wrap: wrap; min-width: 0;}
.library-shell__nav-bottom strong {display: block; font-size: 12px; line-height: 1.4; overflow-wrap: anywhere;}
.library-shell__profile-badge {display: inline-flex; align-items: center; padding: 1px 6px; border-radius: 999px; font-size: 9px; font-weight: 700; line-height: 1.4; white-space: nowrap;}
.library-shell__profile-badge--child {background: var(--app-surface-2); color: var(--app-primary);}
.library-shell__profile-badge--restricted {background: rgba(201, 140, 0, 0.16); color: #b77b00;}
.library-shell__nav-bottom small {display: block; color: var(--app-muted); font-size: 10px; line-height: 1.5; margin-top: 3px; white-space: nowrap;}
@media (min-width: 600px) and (max-width: 899px) {.library-shell--active {grid-template-columns: 84px minmax(0, 1fr);} .library-shell__nav {padding: 22px 8px;} .library-nav-link {flex-direction: column; justify-content: center; gap: 3px; font-size: 10px; padding: 8px 2px;} .library-shell__nav-bottom {justify-content: center;} .library-shell__nav-bottom > div, .library-shell__nav-bottom > .q-icon {display: none;}}
@media (max-width: 899px) {.library-shell__app-promo {display: none;} .library-shell__header-actions .library-shell__app-mobile {display: inline-flex;}}
@media (min-width: 600px) and (max-width: 699px) {
    .library-shell__header {padding-inline: 16px; gap: 12px;}
    .library-shell__quick-search {width: 36px; height: 36px; padding: 0; justify-content: center;}
    .library-shell__quick-search span, .library-shell__quick-search kbd {display: none;}
}
@media (max-width: 599px) {
    .library-shell--active {grid-template: 'header' 64px 'main' minmax(0, 1fr) 'nav' auto / minmax(0, 1fr);}
    .library-shell__header {padding: 0 16px; gap: 8px; border-bottom: 0;}
    .library-brand {font-size: 20px; gap: 9px;}
    .library-brand__mark {width: 30px; height: 30px; border-radius: 9px;}
    .library-shell__collection {display: none;}
    .library-shell__header-actions {gap: 0;}
    .library-shell__random-btn {display: none;}
    .library-shell__quick-search span, .library-shell__quick-search kbd {display: none;}
    .library-shell__quick-search {width: 36px; height: 36px; padding: 0; justify-content: center; border-color: transparent; background: transparent; color: var(--app-text);}
    .library-shell__header-actions .q-btn {min-width: 36px; min-height: 36px;}
    .library-shell__nav {flex-direction: row; justify-content: space-around; gap: 0; padding: 8px 4px max(8px, env(safe-area-inset-bottom)); border-right: 0; border-top: 1px solid var(--app-border); background: var(--app-surface);}
    .library-nav-link {flex: 1; min-width: 0; flex-direction: column; justify-content: center; gap: 3px; min-height: 54px; padding: 0 2px; font-size: 11px; border-radius: 0;}
    .library-nav-link.is-active {background: transparent; color: var(--app-text);}
    .library-nav-link__icon {display: grid; place-items: center; width: 54px; height: 30px; border-radius: 12px;}
    .is-active .library-nav-link__icon {background: var(--app-surface-2); color: var(--app-primary);}
    .library-shell__nav-footer {display: none;}
}
@media (max-width: 359px) {
    .library-shell__header {padding-inline: 8px; gap: 4px;}
    .library-brand {font-size: 17px; gap: 5px;}
}
@media (max-width: 379px) {
    .library-brand span {display:none;}
    .library-shell__header {padding-inline:10px;}
}
</style>

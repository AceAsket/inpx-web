<template>
    <main class="library-page catalog-page" :aria-busy="loading">
        <nav class="catalog-breadcrumbs" aria-label="Путь в каталоге">
            <RouterLink :to="catalogTarget('/books', {}, route.query)">
                Каталог
            </RouterLink><q-icon name="la la-angle-right" /><RouterLink :to="catalogTarget(kind === 'author' ? '/authors' : '/series-index', {}, route.query)">
                {{ kind === 'author' ? 'Авторы' : 'Серии' }}
            </RouterLink>
        </nav>
        <LibraryNotice v-if="error" error title="Не удалось загрузить страницу" :message="error" action-label="Повторить" @action="load" />
        <section class="catalog-entity-heading">
            <span class="catalog-page__muted">{{ kind === 'author' ? 'Автор' : 'Серия' }}</span><h1>{{ name }}</h1>
            <template v-if="data">
                <p class="catalog-page__muted">
                    Книг: {{ data.total }}<span v-if="data.read !== null"> · Прочитано {{ data.read }} из {{ data.total }}</span>
                </p>
                <q-linear-progress v-if="kind === 'series' && data.read !== null && data.total" :value="data.read / data.total" rounded color="primary" class="q-mb-md" />
                <div class="catalog-page__actions">
                    <SeriesDelivery v-if="kind === 'series' && data.total && library.config.value.profileAuthorized && library.config.value.clientApi?.features?.includes('libraryActivity')"
                        :key="name + ':' + library.config.value.currentUserId" :series="name" />
                    <SeriesZipButton v-if="kind === 'series' && data.total" :key="name" :series="name" :api="library.api" />
                    <q-btn v-if="data.next && canRead(data.next)" no-caps unelevated color="primary" icon="la la-book-open" :label="data.read ? (kind === 'series' ? 'Продолжить серию' : 'Продолжить чтение') : 'Начать читать'" @click="library.openBook(data.next)" /><q-btn v-if="library.config.value.profileAuthorized" outline no-caps icon="la la-star" :label="following ? 'В избранном' : 'Следить за новинками'" :disable="!followingReady" :loading="followBusy" @click="toggleFollow" /><q-btn v-if="kind === 'series' && data.total && library.config.value.profileAuthorized" outline no-caps icon="la la-check-circle" label="Отметить серию прочитанной" :loading="marking" @click="markAll" />
                </div>
            </template>
        </section>
        <div v-if="loading && !data" class="catalog-page__loading" role="status">
            <q-spinner size="26px" /> Загружаем книги…
        </div>
        <template v-if="data">
            <nav v-if="data.series.length" class="catalog-series-links" aria-label="Серии автора">
                <RouterLink v-for="series in data.series" :key="series" :to="catalogTarget('/series-details', {name:series}, route.query)">
                    {{ series }}
                </RouterLink>
            </nav>
            <p v-if="!data.total" class="library-empty">
                Книги сейчас недоступны. Возможно, состав библиотеки изменился.
            </p>
            <div class="catalog-book-grid">
                <article v-for="book in data.books" :key="book._uid">
                    <BookTile :book="book" :reading-status="personalSeries ? volumeStatus(book) : undefined" />
                    <div v-if="kind === 'series'" class="catalog-volume">
                        <span>{{ book.serno > 0 ? `Том ${book.serno}` : 'Без номера' }}</span>
                        <button v-if="personalSeries && data.firstUnreadVolume > 0 && book.serno >= data.firstUnreadVolume"
                            type="button" :disabled="marking" @click="markUntil(book)">
                            Отметить прочитанными по том {{ book.serno }} включительно
                        </button>
                    </div>
                </article>
            </div>
            <q-pagination v-if="data.pageCount > 1" :model-value="data.page" :max="data.pageCount" :max-pages="7" boundary-numbers direction-links class="catalog-page__pagination" aria-label="Страницы книг" @update:model-value="page => router.push({path: route.path, query: {...route.query, page}})" />
        </template>
    </main>
</template>
<script setup>
import {computed, ref, watch, onBeforeUnmount, onDeactivated, getCurrentInstance} from 'vue';
import {QPagination} from 'quasar';
import {useRoute, useRouter} from 'vue-router';
import {useLibraryPage} from './useLibraryPage';
import {catalogScope, catalogTarget} from './catalogSearchModel';
import {progress, readable} from './libraryModel';
import BookTile from './BookTile.vue';
import SeriesDelivery from './SeriesDelivery.vue';
import SeriesZipButton from './SeriesZipButton.vue';
import LibraryNotice from './LibraryNotice.vue';
import './catalogPages.css';
const route = useRoute(), router = useRouter(), root = getCurrentInstance().proxy.$root;
const data = ref(null), loading = ref(false), error = ref(''), following = ref(null), followingReady = ref(false), followBusy = ref(false), marking = ref(false);
const kind = computed(() => route.path === '/author-details' ? 'author' : 'series'), name = computed(() => String(route.query.name || ''));
const {library, active} = useLibraryPage('Каталог', load);
const personalSeries = computed(() => kind.value === 'series' && library.config.value.profileAuthorized && data.value?.read != null);
function volumeStatus(book) {
    const fraction = progress(book);
    if (!fraction || book._readerProgress?.hidden) return 'Не начато';
    if (fraction >= .999) return '✓ Прочитано';
    return `Прочитано ${Math.max(1, Math.min(99, Math.round(fraction * 100)))}%`;
}
let request = 0, followRevision = 0, dataKey = '';
const canRead = book => readable(book, library.config.value);
async function load() {
    const id = ++request, revision = library.state.revision, entity = {kind:kind.value,name:name.value}, filters = catalogScope(route.query);
    const key = JSON.stringify([revision,entity,filters]);
    const path = route.fullPath;
    const current = () => id === request && revision === library.state.revision && route.fullPath === path;
    if (key !== dataKey) {
        dataKey = key;
        data.value = null;
        following.value = null;
        followingReady.value = false;
    }
    loading.value = true;
    error.value = '';
    document.title = `${entity.name} · INPX Web`;
    if (library.config.value.profileAuthorized) {
        const currentFollow = followRevision;
        library.api.getLibraryFollows({refresh:false,limit:0}, {suppressProfileLogin:true}).then(result => {
            if (current() && currentFollow === followRevision) setFollowing(result,entity);
        }).catch(() => {});
    }
    try {
        const result = await library.api.catalogEntity({...entity,page:Number(route.query.page) || 1,filters,
            includeFirstUnreadVolume:entity.kind === 'series' && library.config.value.profileAuthorized});
        if (current()) data.value = result;
    } catch (e) {if (current()) error.value = e.message;}
    finally {if (current()) loading.value = false;}
}
function setFollowing(result, entity) {
    following.value = result.follows.find(row => row.kind === entity.kind && row.value.toLowerCase() === entity.name.toLowerCase()) || null;
    followingReady.value = true;
}
async function toggleFollow() {
    if (followBusy.value || !followingReady.value) return;
    followBusy.value = true;
    followRevision++;
    const revision = library.state.revision, entity = {kind:kind.value,name:name.value};
    try {
        const result = await library.api.changeLibraryFollow(following.value ? 'remove' : 'add', following.value ? {id:following.value.id} : {kind:entity.kind,value:entity.name});
        if (active.value && library.config.value.profileAuthorized && revision === library.state.revision
            && entity.kind === kind.value && entity.name === name.value) {
            followRevision++;
            setFollowing(result,entity);
            library.setFavoriteCount(result.unseenCount);
        }
    }
    catch (e) {root.stdDialog.alert(e.message, 'Избранное');} finally {followBusy.value = false;}
}
async function markAll() {
    if (marking.value || !await root.stdDialog.confirm(`Отметить все книги серии «${name.value}» прочитанными?`, 'Прочитанность серии')) return;
    marking.value = true;
    try {await library.api.markSeriesRead(name.value, true); await load(); library.repository.loadReading(true);}
    catch (e) {root.stdDialog.alert(e.message, 'Прочитанность серии');} finally {marking.value = false;}
}
async function markUntil(book) {
    if (marking.value) return;
    const series = name.value, revision = library.state.revision;
    const message = `Отметить прочитанными все тома серии «${series}» по том ${book.serno} включительно? Это касается и томов за пределами текущей страницы и фильтров.`;
    if (!await root.stdDialog.confirm(message, 'Прочитанность серии') || !active.value || revision !== library.state.revision || name.value !== series) return;
    marking.value = true;
    try {await library.api.markSeriesUntil({name: series, bookUid: book._uid}); await load(); library.repository.loadReading(true);}
    catch (e) {root.stdDialog.alert(e.message, 'Прочитанность серии');} finally {marking.value = false;}
}
watch(() => route.fullPath, () => {if (active.value && ['/author-details', '/series-details'].includes(route.path)) load();});
onDeactivated(() => {request++;}); onBeforeUnmount(() => {request++;});
</script>

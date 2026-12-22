<template>
    <div class="library-page">
        <div class="library-page__body profile-page">
            <h1>Профиль</h1>
            <p class="library-page__subtitle">Ваша библиотека и её оформление</p>
            <section class="profile-card" aria-label="Текущий профиль">
                <span class="profile-avatar">{{ name.slice(0, 1).toUpperCase() }}</span>
                <div>
                    <div class="profile-title-row">
                        <h2>{{ name }}</h2>
                        <span v-if="genreBadge" class="profile-genre-badge" :class="`profile-genre-badge--${genreBadge.kind}`">{{ genreBadge.label }}</span>
                    </div>
                    <p>{{ profileSubtitle }}</p>
                </div>
                <q-btn flat no-caps :label="config.profileAuthorized ? 'Сменить' : 'Войти'" @click="config.profileAuthorized ? library.openProfiles() : library.login()" />
            </section>
            <section class="profile-section" aria-label="Оформление">
                <ThemeAppearancePanel />
                <div class="profile-section__divider" />
                <AppConnectionSettings />
            </section>
            <section class="profile-section profile-links" aria-label="Настройки профиля и библиотеки">
                <button type="button" @click="openProfileSettings"><q-icon name="la la-users-cog" size="25px" /><span>Профили и личные настройки<small>Вход, синхронизация и получатели книг</small></span><q-icon name="la la-angle-right" /></button>
                <button type="button" @click="library.openLists()"><q-icon name="la la-bookmark" size="25px" /><span>Полки и списки чтения<small>Ваши подборки и умные полки</small></span><q-icon name="la la-angle-right" /></button>
                <template v-if="hasActivity">
                    <button v-for="page in pages" :key="page.id" type="button" aria-haspopup="dialog" @click="showPage(page)">
                        <q-icon :name="page.icon" size="25px" aria-hidden="true" />
                        <span>{{ page.title }}<small>{{ page.hint }}</small></span>
                        <q-icon name="la la-angle-right" aria-hidden="true" />
                    </button>
                </template>
                <button v-if="hasReadingGoals" type="button" aria-haspopup="dialog" @click="goalsOpen = true">
                    <q-icon name="la la-book-open" size="25px" aria-hidden="true" />
                    <span>Мои цели<small>Цели чтения, календарь и достижения</small></span>
                    <q-icon name="la la-angle-right" aria-hidden="true" />
                </button>
                <button v-if="config.profileAuthorized" type="button" @click="library.openFollows()"><q-icon name="la la-star" size="25px" /><span>Избранные авторы и серии<small>Новые книги любимых авторов</small></span><q-icon name="la la-angle-right" /></button>
                <button v-if="hasShareLinks" type="button" aria-haspopup="dialog" @click="shareLinksOpen = true">
                    <q-icon name="la la-share-alt" size="25px" aria-hidden="true" />
                    <span>Общие ссылки<small>Активные временные ссылки на книги и полки</small></span>
                    <q-icon name="la la-angle-right" aria-hidden="true" />
                </button>
                <button type="button" @click="library.openSettings()"><q-icon name="la la-sliders-h" size="25px" /><span>Настройки библиотеки<small>{{ config.profileAuthorized && config.currentUserProfile?.isAdmin ? 'Каталог, источники и администрирование' : 'Каталог, карточки и подборки' }}</small></span><q-icon name="la la-angle-right" /></button>
            </section>
            <DialogSurface v-if="activity && hasActivity" :model-value="true" variant="reading-goals" @update:model-value="activity = null">
                <template #header>{{ activity.title }}</template>
                <DeliveryHistory v-if="activity.id === 'history'" @open="showBook" />
                <YearReport v-if="activity.id === 'annual'" :genres="library.genreMap.value" @open="showBook" />
                <LiveCollections v-if="activity.id === 'collections'" @open="showBook" />
            </DialogSurface>
            <ShareLinksManagerDialog v-if="hasShareLinks" v-model="shareLinksOpen" />
            <DialogSurface v-if="hasReadingGoals" v-model="goalsOpen" variant="reading-goals">
                <template #header>Мои цели</template>
                <ReadingGoalsPanel />
            </DialogSurface>
            <ProfileTotpPanel v-if="config.profileAuthorized && config.clientApi?.features?.includes('profileTotp')" class="q-mb-lg" />
            <TelegramAccountPanel v-if="config.profileAuthorized" class="q-mb-lg" />
            <div class="profile-bottom"><span>{{ config.name || 'INPX Web' }} {{ config.webAppVersion || config.version }}</span><ProfileLogout /></div>
        </div>
    </div>
</template>

<script setup>
import {computed, defineAsyncComponent, ref, watch} from 'vue';
import TelegramAccountPanel from './TelegramAccountPanel.vue';
import AppConnectionSettings from './AppConnectionSettings.vue';
import ThemeAppearancePanel from '../share/ThemeAppearancePanel.vue';
import DialogSurface from '../share/DialogSurface.vue';
import ProfileLogout from '../share/ProfileLogout.vue';
import {useLibraryPage} from './useLibraryPage';
import profileGenreFilter from '../../../shared/ProfileGenreFilter';

const DeliveryHistory = defineAsyncComponent(() => import('./DeliveryHistory.vue'));
const YearReport = defineAsyncComponent(() => import('./YearReport.vue'));
const LiveCollections = defineAsyncComponent(() => import('./LiveCollections.vue'));
const ReadingGoalsPanel = defineAsyncComponent(() => import('./ReadingGoalsPanel.vue'));
const ProfileTotpPanel = defineAsyncComponent(() => import('./ProfileTotpPanel.vue'));
const ShareLinksManagerDialog = defineAsyncComponent(() => import('./ShareLinksManagerDialog.vue'));
const {library, active} = useLibraryPage('Профиль', () => {});
const {config} = library;
async function openProfileSettings() {
    if (!config.value.profileAuthorized) await library.login();
    if (active.value && config.value.profileAuthorized) library.openProfiles('settings');
}

const name = computed(() => config.value.profileAuthorized ? config.value.currentUserProfile?.name || 'Мой профиль' : 'Гость');
const genreBadge = computed(() => profileGenreFilter.badge(config.value.currentUserProfile?.genreFilter));
const profileSubtitle = computed(() => {
    if (!config.value.profileAuthorized)
        return 'Вы не вошли в профиль';
    if (config.value.currentUserProfile?.isAdmin)
        return 'Администратор библиотеки';
    if (genreBadge.value?.kind === 'child')
        return 'Детский профиль (фильтр жанров)';
    if (genreBadge.value)
        return 'Личный профиль (фильтр жанров)';
    return 'Личный профиль';
});
const hasReadingGoals = computed(() => config.value.profileAuthorized && config.value.clientApi?.features?.includes('readingGoals'));
const hasShareLinks = computed(() => config.value.profileAuthorized && config.value.clientApi?.features?.includes('shareLinks'));
const hasActivity = computed(() => config.value.profileAuthorized && config.value.clientApi?.features?.includes('libraryActivity'));
const activity = ref(null);
const pages = [
    {id:'history', title:'История выдач', hint:'Скачивания и отправки книг', icon:'la la-history'},
    {id:'collections', title:'Живые подборки', hint:'Список ожидания и новые совпадения', icon:'la la-list'},
    {id:'annual', title:'Итоги года', hint:'Книги по месяцам, авторы и жанры', icon:'la la-chart-line'},
];
function showPage(page) {
    activity.value = page;
    if (page.id === 'annual') library.ensureGenres().catch(() => {});
}
function showBook(row) {
    activity.value = null;
    library.openDetails({...row, _uid:row.uid});
}
const goalsOpen = ref(false);
const shareLinksOpen = ref(false);
watch([active, hasReadingGoals, hasShareLinks, () => config.value.currentUserId], () => {activity.value = null; goalsOpen.value = false; shareLinksOpen.value = false;});
</script>

<style scoped>
.profile-page {max-width: 760px;}
.profile-card {display: flex; align-items: center; gap: 18px; padding: 24px; border-radius: 22px; background: var(--app-surface); margin-bottom: 24px;}
.profile-avatar {display: grid; place-items: center; width: 60px; height: 60px; border-radius: 19px; font-size: 25px; background: var(--app-surface-2); color: var(--app-primary); flex-shrink: 0;}
.profile-card > div {flex: 1; min-width: 0;}
.profile-title-row {display: flex; align-items: center; flex-wrap: wrap; gap: 8px;}
.profile-genre-badge {display: inline-flex; align-items: center; padding: 2px 9px; border-radius: 999px; font-size: 11px; font-weight: 700; line-height: 1.4;}
.profile-genre-badge--child {background: var(--app-surface-2); color: var(--app-primary);}
.profile-genre-badge--restricted {background: rgba(201, 140, 0, 0.16); color: #b77b00;}
h2 {font-size: 20px; line-height: 1.4; font-weight: 550; margin: 0; overflow-wrap: anywhere;}
.profile-card p {font-size: 12px; color: var(--app-muted); margin: 5px 0 0;}
.profile-section {padding: 24px; border-radius: 22px; background: var(--app-surface); margin-bottom: 24px;}
.profile-section__divider {height: 1px; background: var(--app-border); margin: 18px 0 12px;}
.profile-links {padding: 10px 24px;}
.profile-links button {display: flex; align-items: center; gap: 16px; width: 100%; background: transparent; color: var(--app-text); border: 0; padding: 18px 0; font: inherit; cursor: pointer; text-align: left;}
.profile-links button + button {border-top: 1px solid var(--app-border);}
.profile-links button > span {flex: 1; font-size: 14px;}
.profile-links button > .q-icon:first-child {color: var(--app-primary);}
small {display: block; color: var(--app-muted); margin-top: 5px; font-size: 12px; line-height: 1.5;}
.profile-bottom {display: flex; align-items: center; justify-content: space-between; gap: 16px; color: var(--app-muted); font-size: 12px;}
@media (max-width: 599px) {.profile-card, .profile-section {padding: 18px;} .profile-links {padding: 0 18px;} .profile-card {gap: 12px;} .profile-avatar {width: 48px; height: 48px; border-radius: 15px;} h2 {font-size: 18px;}}
@media (min-width: 1100px) {.profile-page {max-width: 1160px; display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 0 24px; align-items: start;} h1, .library-page__subtitle, .profile-card, .profile-bottom {grid-column: 1 / -1;} .profile-section {margin-bottom: 20px;}}
</style>

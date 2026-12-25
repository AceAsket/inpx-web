<template>
    <div class="fit row" :class="{'has-audio-bar': audioDocked}">
        <Api ref="api" v-model="accessGranted" />
        <Notify ref="notify" />
        <StdDialog ref="stdDialog" />
        <GlobalAudio ref="globalAudio" :enabled="accessGranted || $route.path === '/reader-lab'" @docked="audioDocked = $event" />

        <LibraryShell v-if="accessGranted || $route.path === '/reader-lab'" class="col" :enabled="isShelvesLayout">
            <router-view v-slot="{ Component }">
                <keep-alive exclude="Reader,ReaderLab,CatalogBook,CatalogEntity">
                    <component :is="Component" class="col" />
                </keep-alive>
            </router-view>
        </LibraryShell>
    </div>
</template>

<script>
//-----------------------------------------------------------------------------
import vueComponent from './vueComponent.js';

//import * as utils from '../share/utils';
import Notify from './share/Notify.vue';
import StdDialog from './share/StdDialog.vue';

import Api from './Api/Api.vue';
import GlobalAudio from './Audio/GlobalAudio.vue';
import LibraryShell from './Library/LibraryShell.vue';
import uiThemes from '../../shared/UiThemes';

const componentOptions = {
    components: {
        Api,
        GlobalAudio,
        Notify,
        StdDialog,

        LibraryShell,
    },
    watch: {
        themeSignature() {
            this.applyTheme();
        },
        '$route.path'(path, previous) {
            this.applyPwaManifest();
            this.applyLibraryLayout();
            this.applyTheme();
            if (previous === '/reader-lab' && path !== previous && !this.accessGranted)
                this.$root.api?.updateConfig();
        },
    },

};
class App {
    _options = componentOptions;
    accessGranted = false;
    audioDocked = false;
    systemDark = false;

    created() {
        this.commit = this.$store.commit;

        //root route
        let cachedRoute = '';
        let cachedPath = '';
        this.$root.getRootRoute = () => {
            if (this.$route.path != cachedPath) {
                cachedPath = this.$route.path;
                const m = cachedPath.match(/^(\/[^/]*).*$/i);
                cachedRoute = (m ? m[1] : this.$route.path);
            }
            return cachedRoute;
        }

        this.$root.isMobileDevice = /Android|webOS|iPhone|iPad|iPod|BlackBerry/i.test(navigator.userAgent);
        this.$root.setAppTitle = this.setAppTitle;

        //global keyHooks
        this.keyHooks = [];
        this.keyHook = (event) => {
            for (const hook of this.keyHooks)
                hook(event);
        }

        this.$root.addKeyHook = (hook) => {
            if (this.keyHooks.indexOf(hook) < 0)
                this.keyHooks.push(hook);
        }

        this.$root.removeKeyHook = (hook) => {
            const i = this.keyHooks.indexOf(hook);
            if (i >= 0)
                this.keyHooks.splice(i, 1);
        }

        document.addEventListener('keyup', (event) => {
            this.keyHook(event);
        });
        document.addEventListener('keypress', (event) => {
            this.keyHook(event);
        });
        document.addEventListener('keydown', (event) => {
            this.keyHook(event);
        });        
    }

    mounted() {
        this.$root.globalAudio = this.$refs.globalAudio;
        this.$root.api = this.$refs.api;
        this.$root.notify = this.$refs.notify;
        this.$root.stdDialog = this.$refs.stdDialog;

        this.setupSystemThemeListener();
        this.applyLibraryLayout();
        this.applyTheme();
        this.applyPwaManifest();
        this.setAppTitle();
    }

    beforeUnmount() {
        this.teardownSystemThemeListener();
    }

    setupSystemThemeListener() {
        if (typeof window === 'undefined' || typeof window.matchMedia !== 'function')
            return;
        const media = window.matchMedia('(prefers-color-scheme: dark)');
        this.systemDark = !!media.matches;
        this._systemThemeMedia = media;
        this._systemThemeHandler = event => {
            this.systemDark = !!event.matches;
        };
        if (typeof media.addEventListener === 'function')
            media.addEventListener('change', this._systemThemeHandler);
        else if (typeof media.addListener === 'function')
            media.addListener(this._systemThemeHandler);
    }

    teardownSystemThemeListener() {
        const media = this._systemThemeMedia;
        const handler = this._systemThemeHandler;
        if (!media || !handler)
            return;
        if (typeof media.removeEventListener === 'function')
            media.removeEventListener('change', handler);
        else if (typeof media.removeListener === 'function')
            media.removeListener(handler);
        this._systemThemeMedia = null;
        this._systemThemeHandler = null;
    }

    get config() {
        return this.$store.state.config;
    }

    get rootRoute() {
        return this.$root.getRootRoute();
    }

    get isReaderRoute() {
        return this.$route.path === '/reader';
    }

    get settings() {
        return this.$store.state.settings;
    }

    get darkTheme() {
        return uiThemes.resolveEffectiveDark(
            this.settings.themeMode,
            this.settings.darkTheme,
            this.systemDark,
        );
    }

    get uiTheme() {
        return uiThemes.normalizeUiTheme(this.settings.uiTheme);
    }

    get uiAccent() {
        return uiThemes.normalizeHex(this.settings.uiAccent);
    }

    get uiDensity() {
        return uiThemes.normalizeUiDensity(this.settings.uiDensity);
    }

    get themeSignature() {
        return `${this.darkTheme ? '1' : '0'}|${this.uiTheme}|${this.uiAccent}|${this.uiDensity}|${this.isShelvesLayout ? '1' : '0'}`;
    }

    get isShelvesLayout() {
        return !this.$route.path.startsWith('/reader');
    }

    applyLibraryLayout() {
        if (this.isShelvesLayout) document.body.dataset.catalogAppearance = 'shelves';
        else delete document.body.dataset.catalogAppearance;
    }

    applyTheme() {
        const isDark = this.darkTheme;
        this.$q.dark.set(isDark);
        if (!this.isShelvesLayout) {
            delete document.body.dataset.uiTheme;
            delete document.body.dataset.uiDensity;
            if (Array.isArray(this._appliedThemeVars)) {
                for (const key of this._appliedThemeVars)
                    document.body.style.removeProperty(key);
                this._appliedThemeVars = [];
            }
            return;
        }
        document.body.dataset.uiTheme = this.uiTheme;
        document.body.dataset.uiDensity = this.uiDensity;
        const resolved = uiThemes.resolveThemeTokens(this.uiTheme, isDark, this.uiAccent);
        const appliedKeys = Object.keys(resolved.cssVars);
        for (const key of appliedKeys)
            document.body.style.setProperty(key, resolved.cssVars[key]);
        this._appliedThemeVars = appliedKeys;
    }

    applyPwaManifest() {
        const manifest = document.querySelector('link[rel="manifest"]');
        if (!manifest)
            return;

        manifest.setAttribute('href', this.isReaderRoute ? 'reader.webmanifest?v=reader-icon-4' : 'manifest.webmanifest?v=catalog-icon-5');
        const appleTitle = document.querySelector('meta[name="apple-mobile-web-app-title"]');
        if (appleTitle)
            appleTitle.setAttribute('content', this.isReaderRoute ? 'INPX Reader' : 'INPX Web');

        const appleIcon = document.querySelector('link[rel="apple-touch-icon"]');
        if (appleIcon)
            appleIcon.setAttribute('href', this.isReaderRoute ? 'reader-icon-192.png?v=reader-icon-4' : 'pwa-icon-192.png?v=catalog-icon-5');

        let favicon = document.querySelector('link[rel="icon"]');
        if (!favicon) {
            favicon = document.createElement('link');
            favicon.setAttribute('rel', 'icon');
            document.head.appendChild(favicon);
        }
        favicon.setAttribute('type', 'image/x-icon');
        favicon.setAttribute('href', this.isReaderRoute ? 'reader-favicon.ico?v=reader-icon-4' : 'favicon.ico?v=catalog-icon-5');
    }

    setAppTitle(title) {
        if (title) {
            document.title = title;
        }
    }
}

export default vueComponent(App);
//-----------------------------------------------------------------------------
</script>

<style scoped>
</style>

<style>
body, html, #app {    
    margin: 0;
    padding: 0;
    width: 100%;
    height: 100%;
    font: normal 14px Inter, ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", Arial, sans-serif;
    letter-spacing: 0;
}

/* Keep Quasar's inherited border-box sizing inside native disclosures. */
details::details-content {
    box-sizing: inherit;
}

body {
    --app-bg: #f5f8fb;
    --app-surface: #ffffff;
    --app-surface-2: #eef9f6;
    --app-surface-3: #edf2f7;
    --app-text: #172026;
    --app-muted: #60707d;
    --app-border: #d6e2ea;
    --app-link: #087f8c;
    --app-primary: #0f9f8f;
    --app-secondary: #e85d75;
    --app-accent: #e85d75;
    --app-danger: #d64550;
    --app-shadow: 0 16px 42px rgba(23, 32, 38, 0.12);
    background: var(--app-bg);
    color: var(--app-text);
}

.root {
    background: var(--app-bg);
    color: var(--app-text);
}

.q-field--outlined .q-field__control {
    border-radius: 8px;
    background: var(--app-surface);
    min-height: 42px;
    transition: border-color 0.18s ease, box-shadow 0.18s ease, background-color 0.18s ease;
}

.q-field--outlined .q-field__control::before {
    border-color: var(--app-border);
}

.q-field--outlined .q-field__control:hover::before {
    border-color: #9ab0c4;
}

.q-field--focused .q-field__control {
    box-shadow: 0 0 0 3px rgba(15, 159, 143, 0.16);
}

.q-field--focused .q-field__control::after {
    border-color: var(--app-primary);
}

.q-field__label,
.q-field__native {
    color: var(--app-text);
}

.q-field--outlined input.q-field__native:is(:autofill, :-webkit-autofill) {
    box-shadow: inset 0 0 0 100px var(--field-autofill-bg, var(--app-field-bg, var(--app-surface)));
    -webkit-text-fill-color: var(--field-autofill-text, var(--app-text));
    caret-color: var(--field-autofill-text, var(--app-text));
}

.q-field--outlined .q-field__label:has(+ input.q-field__native:is(:autofill, :-webkit-autofill)) {
    z-index: 1;
}

.q-btn {
    border-radius: 8px;
    font-weight: 650;
    letter-spacing: 0;
}

.q-btn.bg-primary {
    background: var(--app-primary) !important;
}

.q-btn.bg-secondary {
    background: var(--app-secondary) !important;
}

.q-btn-toggle {
    border-radius: 8px;
    overflow: hidden;
    box-shadow: 0 0 0 1px rgba(15, 159, 143, 0.18);
}

.q-btn-toggle .q-btn {
    min-height: 34px;
}

.q-menu,
.q-dialog__inner > div {
    border-radius: 8px;
    box-shadow: var(--app-shadow);
}

.bg-white {
    background: var(--app-surface) !important;
    color: var(--app-text) !important;
}

.bg-cyan-2 {
    background: var(--app-surface-2) !important;
    color: var(--app-text) !important;
}

.bg-yellow-1 {
    background: #e9f8f4 !important;
    color: #0b6159 !important;
}

.bg-green-4 {
    background: #087f8c !important;
    color: #ffffff !important;
}

.text-green,
.text-green-10 {
    color: #087f8c !important;
}

.text-blue-10,
.text-primary {
    color: var(--app-link) !important;
}

.clickable,
a {
    color: var(--app-link);
}

.clickable,
.clickable2,
.button,
.q-btn {
    transition: background-color 0.18s ease, color 0.18s ease, box-shadow 0.18s ease, opacity 0.18s ease, filter 0.18s ease;
}

.odd-item {
    background-color: var(--app-surface-3) !important;
}

.odd-item,
.book-view {
    border-radius: 8px;
}

.separator {
    border-bottom-color: var(--app-border) !important;
}

.book-row {
    border-left: 2px solid rgba(15, 159, 143, 0.16);
    padding-left: 10px;
}

body.body--dark .book-row {
    border-left-color: rgba(20, 184, 166, 0.24);
}

.q-tooltip {
    border-radius: 8px;
}

body.body--dark {
    color-scheme: dark;
    --q-primary: #14b8a6;
    --q-secondary: #f4728b;
    --q-accent: #f4728b;
    --app-bg: #151719;
    --app-surface: #202326;
    --app-field-bg: #171a1c;
    --app-surface-2: #182725;
    --app-surface-3: #1b1e21;
    --app-text: #eef3f4;
    --app-muted: #a8b3b8;
    --app-border: #354248;
    --app-link: #5eead4;
    --app-primary: #14b8a6;
    --app-secondary: #f4728b;
    --app-accent: #f4728b;
    --app-danger: #fb7185;
    --app-shadow: 0 14px 42px rgba(0, 0, 0, 0.55);
    background: var(--app-bg);
    color: var(--app-text);
}

body.body--dark .root {
    background: var(--app-bg);
    color: var(--app-text);
}

body.body--dark .bg-white:not(.std-dialog-card--reader),
body.body--dark .bg-yellow-1 {
    background: var(--app-surface) !important;
    color: var(--app-text) !important;
}

body.body--dark .bg-cyan-2 {
    background: var(--app-surface-2) !important;
    color: var(--app-text) !important;
}

body.body--dark .bg-green-4 {
    background: #0f766e !important;
    color: #ecfeff !important;
}

body.body--dark .bg-primary {
    background: var(--app-primary) !important;
}

body.body--dark .bg-secondary {
    background: var(--app-secondary) !important;
    color: #1f1116 !important;
}

body.body--dark .text-black,
body.body--dark .text-grey-8,
body.body--dark .text-grey-6,
body.body--dark .text-grey-5 {
    color: #d8e1ea !important;
}

body.body--dark .text-green,
body.body--dark .text-green-10,
body.body--dark .text-positive {
    color: #5eead4 !important;
}

body.body--dark .text-blue-10,
body.body--dark .text-primary {
    color: var(--app-link) !important;
}

body.body--dark .text-red,
body.body--dark .text-negative {
    color: #ff8a8a !important;
}

body.body--dark .text-warning {
    color: var(--app-accent) !important;
}

body.body--dark .clickable,
body.body--dark a {
    color: var(--app-link);
}

body.body--dark .tool-panel {
    background:
        linear-gradient(180deg, rgba(20, 184, 166, 0.14) 0%, rgba(244, 114, 139, 0.08) 100%),
        var(--app-surface) !important;
    border-bottom-color: var(--app-border);
    box-shadow: 0 12px 32px rgba(0, 0, 0, 0.38);
}

body.body--dark .separator {
    border-bottom-color: var(--app-border);
}

body.body--dark .odd-item {
    background-color: var(--app-surface-3) !important;
}

body.body--dark [style*="color: #555"],
body.body--dark [style*="color: blue"] {
    color: var(--app-link) !important;
}

body.body--dark .button {
    border: 1px solid rgba(148, 163, 184, 0.22);
}

body.body--dark .button:hover {
    opacity: 1;
    filter: brightness(1.12);
}

body.body--dark .q-btn-toggle {
    box-shadow: 0 0 0 1px rgba(20, 184, 166, 0.24);
}

body.body--dark .q-btn-toggle .q-btn {
    background: var(--app-surface-3);
    color: var(--app-text);
}

body.body--dark .q-btn-toggle .q-btn.bg-primary {
    background: var(--app-primary) !important;
    color: var(--library-on-primary, #071b1a) !important;
}

body.body--dark .q-dialog__inner > div:not(.std-dialog-card--reader) {
    background: var(--app-surface) !important;
    color: var(--app-text) !important;
    box-shadow: 0 12px 40px rgba(0, 0, 0, 0.55);
}

body.body--dark .q-menu {
    background: var(--app-surface);
    color: var(--app-text);
}

body.body--dark .q-item.q-router-link--active,
body.body--dark .q-item--active {
    color: var(--app-link);
}

body.body--dark .q-field__control,
body.body--dark .q-field__native,
body.body--dark .q-field__label {
    color: var(--app-text);
}

body.body--dark .q-field--outlined .q-field__control {
    background: var(--app-field-bg);
}

body.body--dark .q-field--outlined .q-field__control::before {
    border-color: var(--app-border);
}

body.body--dark .q-field--outlined .q-field__control:hover::before {
    border-color: var(--app-accent);
}

body.body--dark .q-field--focused .q-field__control::after {
    border-color: var(--app-primary);
}

body.body--dark .std-dialog-card--reader .q-field__control,
body.body--dark .std-dialog-card--reader .q-field__native,
body.body--dark .std-dialog-card--reader .q-field__label,
body.body--dark .std-dialog-card--reader .q-field__append,
body.body--dark .std-dialog-card--reader .q-icon {
    color: var(--reader-text) !important;
}

body.body--dark .std-dialog-card--reader .q-field--outlined .q-field__control {
    background: var(--reader-surface-2) !important;
}

body.body--dark .std-dialog-card--reader .q-field--outlined .q-field__control::before {
    border-color: var(--reader-border) !important;
}

body.body--dark .std-dialog-card--reader .q-field--focused .q-field__control::after {
    border-color: var(--reader-accent) !important;
}

body.body--dark pre {
    color: var(--app-text);
}

.dborder {
    border: 2px solid yellow;
}

.icon-rotate {
    vertical-align: middle;
    animation: rotating 2s linear infinite;
}

.q-dialog__inner--minimized {
    padding: 10px !important;
}

.q-dialog__inner--minimized > div {
    max-width: 800px !important;
}

.q-dialog__inner--minimized > div:not(.library-dialog-card, .catalog-filters-dialog) {
    max-height: 100% !important;
}

@keyframes rotating { 
    from { 
        transform: rotate(0deg); 
    } to { 
        transform: rotate(360deg); 
    }
}

body[data-catalog-appearance="shelves"][data-ui-theme="eink"] {
    --app-shadow: none;
}

body[data-catalog-appearance="shelves"][data-ui-theme="eink"] *,
body[data-catalog-appearance="shelves"][data-ui-theme="eink"] *::before,
body[data-catalog-appearance="shelves"][data-ui-theme="eink"] *::after {
    transition: none !important;
}

body[data-catalog-appearance="shelves"][data-ui-theme="eink"] .profile-card,
body[data-catalog-appearance="shelves"][data-ui-theme="eink"] .profile-section,
body[data-catalog-appearance="shelves"][data-ui-theme="eink"] .library-result-card,
body[data-catalog-appearance="shelves"][data-ui-theme="eink"] .current-book,
body[data-catalog-appearance="shelves"][data-ui-theme="eink"] .library-dialog-card,
body[data-catalog-appearance="shelves"][data-ui-theme="eink"] .std-dialog-card:not(.std-dialog-card--reader) {
    border: 1px solid var(--app-border) !important;
    box-shadow: none !important;
}

body[data-catalog-appearance="shelves"][data-ui-density="compact"] .library-page {
    padding: 18px 24px 28px;
}

body[data-catalog-appearance="shelves"][data-ui-density="compact"] .library-page h1 {
    font-size: 24px;
}

body[data-catalog-appearance="shelves"][data-ui-density="compact"] .library-page__subtitle {
    margin: 6px 0 18px;
}

body[data-catalog-appearance="shelves"][data-ui-density="compact"] .library-result-card {
    padding: 13px;
    gap: 13px;
    border-radius: 14px;
}

body[data-catalog-appearance="shelves"][data-ui-density="compact"] .library-result-card__cover {
    width: 68px;
}

body[data-catalog-appearance="shelves"][data-ui-density="compact"] .library-result-card__title {
    font-size: 15px;
}

body[data-catalog-appearance="shelves"][data-ui-density="compact"] .search--shelves .title-grid:not(.title-grid--list),
body[data-catalog-appearance="shelves"][data-ui-density="compact"] .search--shelves .extended-grid:not(.extended-grid--list),
body[data-catalog-appearance="shelves"][data-ui-density="compact"] .search--shelves .discovery-grid:not(.discovery-grid--list) {
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 320px), 1fr));
    gap: 12px 14px;
}

body[data-catalog-appearance="shelves"][data-ui-density="compact"] .book-shelf {
    margin-top: 18px;
}

body[data-catalog-appearance="shelves"][data-ui-density="compact"] .book-shelf__strip {
    gap: 14px;
}

body[data-catalog-appearance="shelves"][data-ui-density="compact"] .profile-card,
body[data-catalog-appearance="shelves"][data-ui-density="compact"] .profile-section {
    padding: 18px;
    margin-bottom: 16px;
}

body[data-catalog-appearance="shelves"][data-ui-density="large"] .library-page {
    padding: 28px 36px 42px;
}

body[data-catalog-appearance="shelves"][data-ui-density="large"] .library-page h1 {
    font-size: 32px;
}

body[data-catalog-appearance="shelves"][data-ui-density="large"] .library-result-card {
    padding: 24px;
    gap: 22px;
}

body[data-catalog-appearance="shelves"][data-ui-density="large"] .library-result-card__cover {
    width: 104px;
}

body[data-catalog-appearance="shelves"][data-ui-density="large"] .library-result-card__title {
    font-size: 19px;
}

body[data-catalog-appearance="shelves"][data-ui-density="large"] .library-result-card__author {
    font-size: 15px;
}

body[data-catalog-appearance="shelves"][data-ui-density="large"] .book-tile__title {
    font-size: 15px;
}

body[data-catalog-appearance="shelves"][data-ui-density="large"] .book-tile__author {
    font-size: 13px;
}

body[data-catalog-appearance="shelves"][data-ui-density="large"] .search--shelves .title-grid:not(.title-grid--list),
body[data-catalog-appearance="shelves"][data-ui-density="large"] .search--shelves .extended-grid:not(.extended-grid--list),
body[data-catalog-appearance="shelves"][data-ui-density="large"] .search--shelves .discovery-grid:not(.discovery-grid--list) {
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 440px), 1fr));
    gap: 20px 22px;
}

body[data-catalog-appearance="shelves"][data-ui-density="large"] .book-shelf__strip {
    gap: 24px;
}

</style>

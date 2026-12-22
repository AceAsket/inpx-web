<template>
    <div class="theme-panel" :class="{'theme-panel--compact': compact}">
        <div class="theme-panel__block">
            <div class="theme-panel__label">Режим</div>
            <div class="theme-segment" role="group" aria-label="Режим темы">
                <button
                    v-for="mode in modes"
                    :key="mode.value"
                    type="button"
                    class="theme-segment__btn"
                    :class="{'is-active': currentMode === mode.value}"
                    :aria-pressed="currentMode === mode.value ? 'true' : 'false'"
                    @click="selectMode(mode.value)"
                >
                    <q-icon :name="modeIcon(mode.value)" size="16px" aria-hidden="true" />
                    <span>{{ mode.label }}</span>
                </button>
            </div>
        </div>

        <div class="theme-panel__block">
            <div class="theme-panel__label">Палитра</div>
            <div class="theme-cards" role="group" aria-label="Цветовая тема">
                <button
                    v-for="item in themeItems"
                    :key="item.id"
                    type="button"
                    class="theme-card"
                    :class="{'is-active': currentTheme === item.id}"
                    :aria-pressed="currentTheme === item.id ? 'true' : 'false'"
                    :title="item.description"
                    @click="selectTheme(item.id)"
                >
                    <span class="theme-card__preview" :style="previewStyle(item.preview)" aria-hidden="true">
                        <span class="theme-card__bar" :style="{background: item.preview.surface, borderColor: item.preview.border}">
                            <span class="theme-card__dot" :style="{background: item.preview.primary}" />
                            <span class="theme-card__line" :style="{background: item.preview.text}" />
                        </span>
                    </span>
                    <span class="theme-card__name">{{ item.label }}</span>
                </button>
            </div>
        </div>

        <div class="theme-panel__block">
            <div class="theme-panel__head">
                <span class="theme-panel__label">Акцентный цвет</span>
                <span v-if="customAccent" class="theme-contrast-badge">
                    {{ contrastLabel }}
                </span>
            </div>
            <div class="accent-row" role="group" aria-label="Акцентный цвет">
                <button
                    v-for="preset in accentPresets"
                    :key="preset.id"
                    type="button"
                    class="accent-chip"
                    :class="{'is-active': isAccentSelected(preset.hex), 'accent-chip--auto': !preset.hex}"
                    :aria-label="preset.label"
                    :aria-pressed="isAccentSelected(preset.hex) ? 'true' : 'false'"
                    :title="preset.label"
                    @click="selectAccent(preset.hex)"
                >
                    <span v-if="!preset.hex" class="accent-chip__auto-text">Авто</span>
                    <span v-else class="accent-chip__dot" :style="{background: preset.hex}" />
                </button>
                <label class="accent-picker" :class="{'is-active': isCustomPickerActive}" title="Свой цвет">
                    <input
                        type="color"
                        class="accent-picker__input"
                        aria-label="Свой акцентный цвет"
                        :value="customAccent || resolved.palette.primary"
                        @input="onCustomAccentInput"
                    />
                    <span class="accent-picker__swatch" :style="{background: resolved.palette.primary}">
                        <q-icon name="la la-palette" size="14px" :style="{color: resolved.palette.onPrimary}" aria-hidden="true" />
                    </span>
                </label>
            </div>
        </div>

        <div class="theme-panel__block">
            <div class="theme-panel__label">Плотность интерфейса</div>
            <div class="theme-segment" role="group" aria-label="Плотность интерфейса">
                <button
                    v-for="item in densities"
                    :key="item.value"
                    type="button"
                    class="theme-segment__btn"
                    :class="{'is-active': currentDensity === item.value}"
                    :aria-pressed="currentDensity === item.value ? 'true' : 'false'"
                    @click="selectDensity(item.value)"
                >
                    <span>{{ item.label }}</span>
                </button>
            </div>
        </div>

        <q-toggle
            class="theme-panel__toggle"
            :model-value="followAppTheme"
            color="primary"
            dense
            label="Тема читалки следует за приложением"
            @update:model-value="setFollowAppTheme"
        />
        <div v-if="profile && sync.available" class="theme-panel__sync">
            <q-toggle class="theme-panel__device" dense color="primary" :model-value="sync.local"
                label="Использовать отдельные настройки на этом устройстве"
                @update:model-value="setLocal" />
            <small v-if="sync.error && !sync.local" role="status">
                Синхронизация не удалась.
                <button type="button" class="theme-panel__retry" @click="root.api.uiSync.flush()">Повторить</button>
            </small>
            <small v-else>{{ sync.local ? 'Оформление, каталог и витрина сохраняются в этом браузере для текущего адреса.' : 'Оформление, каталог и витрина синхронизируются с профилем.' }}</small>
        </div>
    </div>
</template>

<script setup>
import {computed, getCurrentInstance} from 'vue';
import {useStore} from 'vuex';
import {useQuasar} from 'quasar';
import uiThemes from '../../../shared/UiThemes';

defineProps({compact: {type: Boolean, default: false}});

const store = useStore();
const $q = useQuasar();
const root = getCurrentInstance().proxy.$root;

const modes = uiThemes.THEME_MODES;
const accentPresets = uiThemes.ACCENT_PRESETS;
const densities = uiThemes.UI_DENSITIES;

const settings = computed(() => store.state.settings || {});
const sync = computed(() => store.state.uiSync);
const profile = computed(() => {
    const config = store.state.config;
    return config.profileAuthorized && !config.currentUserProfile?.anonymousProfile ? config.currentUserProfile : null;
});
const followAppTheme = computed(() => profile.value
    ? profile.value.readerPreferences?.followAppTheme === true : !!settings.value.readerFollowAppTheme);
const isDark = computed(() => $q.dark.isActive);
const currentMode = computed(() => uiThemes.effectiveThemeMode(settings.value.themeMode, settings.value.darkTheme));
const currentTheme = computed(() => uiThemes.normalizeUiTheme(settings.value.uiTheme));
const customAccent = computed(() => uiThemes.normalizeHex(settings.value.uiAccent));
const currentDensity = computed(() => uiThemes.normalizeUiDensity(settings.value.uiDensity));

const resolved = computed(() => uiThemes.resolveThemeTokens(currentTheme.value, isDark.value, customAccent.value));

const themeItems = computed(() => uiThemes.UI_THEMES.map(theme => ({
    id: theme.id,
    label: theme.label,
    description: theme.description,
    preview: isDark.value ? theme.dark : theme.light,
})));

const presetHexes = new Set(accentPresets.map(item => uiThemes.normalizeHex(item.hex)).filter(Boolean));
const isCustomPickerActive = computed(() => Boolean(customAccent.value) && !presetHexes.has(customAccent.value));

const contrastLabel = computed(() => {
    const info = resolved.value.accentInfo;
    const ratio = (info.finalRatio || 0).toFixed(1);
    if (info.adjusted)
        return `Контраст скорректирован · ${ratio}:1`;
    return `Контраст ${ratio}:1`;
});

function modeIcon(mode) {
    if (mode === 'light') return 'la la-sun';
    if (mode === 'dark') return 'la la-moon';
    return 'la la-adjust';
}

function previewStyle(palette) {
    return {
        background: palette.bg,
        borderColor: palette.border,
    };
}

function isAccentSelected(hex) {
    const normalized = uiThemes.normalizeHex(hex);
    return normalized === customAccent.value;
}

function selectMode(mode) {
    if (mode === 'auto') {
        const systemDark = typeof window !== 'undefined' && typeof window.matchMedia === 'function'
            ? window.matchMedia('(prefers-color-scheme: dark)').matches
            : isDark.value;
        store.commit('setSettings', {themeMode: 'auto', darkTheme: !!systemDark});
        return;
    }
    store.commit('setSettings', {themeMode: mode, darkTheme: mode === 'dark'});
}

function setLocal(local) {
    root.api.uiSync.setLocal(local);
    if (!local) root.api.readerThemeSync?.refresh();
}

function selectTheme(id) {
    store.commit('setSettings', {uiTheme: uiThemes.normalizeUiTheme(id)});
}

function selectAccent(hex) {
    store.commit('setSettings', {uiAccent: uiThemes.normalizeHex(hex)});
}

function onCustomAccentInput(event) {
    const value = uiThemes.normalizeHex(event && event.target && event.target.value);
    if (value)
        store.commit('setSettings', {uiAccent: value});
}

function selectDensity(density) {
    store.commit('setSettings', {uiDensity: uiThemes.normalizeUiDensity(density)});
}

async function setFollowAppTheme(value) {
    if (!profile.value) {
        store.commit('setSettings', {readerFollowAppTheme: value});
        return;
    }
    const sync = root.api.readerThemeSync;
    try {
        await root.api.updateReaderPreferences({followAppTheme: value}, {userId: profile.value.id, suppressProfileLogin: true});
    } catch (error) {
        if (sync === root.api.readerThemeSync)
            root.stdDialog.alert(error.message, 'Не удалось сохранить тему читалки');
    }
}
</script>

<style scoped>
.theme-panel__sync small {display: block; color: var(--app-muted); line-height: 1.4; margin-top: 6px;}
.theme-panel__retry {background: none; border: 0; color: var(--app-link); cursor: pointer; padding: 0; text-decoration: underline;}
.theme-panel {display: flex; flex-direction: column; gap: 16px; min-width: 0;}
.theme-panel--compact {gap: 13px;}
.theme-panel__block {display: flex; flex-direction: column; gap: 8px; min-width: 0;}
.theme-panel__head {display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: 6px;}
.theme-panel__label {font-size: 12px; font-weight: 600; color: var(--app-muted); letter-spacing: .01em;}
.theme-segment {display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 4px; padding: 3px; border-radius: 12px; background: var(--app-surface-3); border: 1px solid var(--app-border);}
.theme-segment__btn {display: inline-flex; align-items: center; justify-content: center; gap: 6px; min-height: 34px; min-width: 0; padding: 4px 8px; border: 0; border-radius: 9px; background: transparent; color: var(--app-muted); font: inherit; font-size: 13px; font-weight: 550; cursor: pointer;}
.theme-segment__btn.is-active {background: var(--app-surface); color: var(--app-primary); box-shadow: 0 1px 4px rgba(0, 0, 0, .1);}
.theme-segment__btn:focus-visible, .theme-card:focus-visible, .accent-chip:focus-visible {outline: 2px solid var(--app-primary); outline-offset: 2px;}
.theme-cards {display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 8px;}
.theme-card {display: flex; flex-direction: column; align-items: stretch; gap: 6px; padding: 8px; border: 1px solid var(--app-border); border-radius: 12px; background: var(--app-surface); color: var(--app-text); font: inherit; cursor: pointer; text-align: left; min-width: 0;}
.theme-card.is-active {border-color: var(--app-primary); box-shadow: 0 0 0 1px var(--app-primary); background: var(--app-surface-2);}
.theme-card__preview {display: flex; align-items: center; height: 28px; padding: 4px; border-radius: 7px; border: 1px solid transparent;}
.theme-card__bar {display: flex; align-items: center; gap: 6px; width: 100%; height: 100%; padding: 0 6px; border-radius: 5px; border: 1px solid transparent;}
.theme-card__dot {width: 9px; height: 9px; border-radius: 999px; flex-shrink: 0;}
.theme-card__line {height: 5px; flex: 1; border-radius: 3px; opacity: .75;}
.theme-card__name {font-size: 12px; font-weight: 550; white-space: nowrap; overflow: hidden; text-overflow: ellipsis;}
.theme-contrast-badge {font-size: 11px; font-weight: 550; padding: 2px 8px; border-radius: 999px; background: var(--app-surface-2); color: var(--app-primary);}
.accent-row {display: flex; align-items: center; flex-wrap: wrap; gap: 8px;}
.accent-chip {display: inline-flex; align-items: center; justify-content: center; height: 32px; min-width: 32px; padding: 0; border-radius: 999px; border: 1px solid var(--app-border); background: var(--app-surface); color: var(--app-text); font: inherit; font-size: 12px; font-weight: 550; cursor: pointer;}
.accent-chip--auto {padding: 0 12px;}
.accent-chip.is-active {border-color: var(--app-primary); box-shadow: 0 0 0 2px var(--app-primary);}
.accent-chip__dot {width: 20px; height: 20px; border-radius: 999px;}
.accent-picker {position: relative; display: inline-flex; align-items: center; justify-content: center; width: 32px; height: 32px; border-radius: 999px; border: 1px solid var(--app-border); cursor: pointer;}
.accent-picker.is-active {border-color: var(--app-primary); box-shadow: 0 0 0 2px var(--app-primary);}
.accent-picker__input {position: absolute; inset: 0; opacity: 0; width: 100%; height: 100%; cursor: pointer; border: 0; padding: 0;}
.accent-picker__swatch {display: grid; place-items: center; width: 22px; height: 22px; border-radius: 999px;}
.theme-panel__toggle, .theme-panel__device {margin-top: 2px; font-size: 13px;}
@media (max-width: 479px) {
    .theme-cards {grid-template-columns: repeat(2, minmax(0, 1fr));}
    .theme-segment__btn {font-size: 12px; gap: 4px; padding: 4px;}
}
</style>

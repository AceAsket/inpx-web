<template>
    <DialogSurface v-model="open" variant="share-links">
        <template #header>
            <span>Общие ссылки</span>
        </template>
        <div ref="dialogContent" class="share-manager">
            <div class="share-manager__toolbar">
                <q-checkbox
                    v-if="isAdmin"
                    v-model="showAll"
                    dense
                    label="Показать ссылки всех профилей"
                    @update:model-value="load"
                />
                <q-btn flat dense no-caps icon="la la-sync" label="Обновить" :loading="loading" @click="load" />
            </div>

            <p v-if="error" class="share-manager__error" role="alert">
                {{ error }}
            </p>

            <div v-if="loading && !links.length" class="share-manager__state">
                <q-spinner size="22px" color="primary" /> Загрузка…
            </div>

            <div v-else-if="!links.length" class="share-manager__state">
                Активных общих ссылок пока нет. Создайте ссылку в меню «Поделиться» у книги или в списке полок.
            </div>

            <div v-else class="share-manager__list">
                <article v-for="item in links" :key="item.id" class="share-manager__row">
                    <div class="share-manager__meta">
                        <div class="share-manager__title">
                            <span class="share-manager__badge">{{ item.kind === 'shelf' ? 'Полка' : 'Книга' }}</span>
                            <strong>{{ item.title }}</strong>
                        </div>
                        <small>
                            {{ formatExpiry(item.expiresAt) }}
                            · {{ formatDownloads(item) }}
                            <template v-if="showAll && item.ownerId"> · профиль: {{ item.ownerId }}</template>
                        </small>
                    </div>
                    <div class="share-manager__actions">
                        <q-btn flat dense round icon="la la-copy" aria-label="Копировать ссылку" title="Копировать ссылку" @click="copyLink(item)" />
                        <q-btn flat dense round icon="la la-external-link-alt" aria-label="Открыть ссылку" title="Открыть ссылку" :href="absoluteUrl(item.url)" target="_blank" rel="noopener noreferrer" />
                        <q-btn flat dense round color="negative" icon="la la-trash" aria-label="Отозвать ссылку" title="Отозвать ссылку" :loading="revokingId === item.id" @click="revoke(item)" />
                    </div>
                </article>
            </div>
        </div>
    </DialogSurface>
</template>

<script setup>
import {ref, computed, watch, getCurrentInstance} from 'vue';
import {useStore} from 'vuex';
import DialogSurface from '../share/DialogSurface.vue';
import {copyTextToClipboard} from '../../share/utils';

const props = defineProps({modelValue: Boolean});
const emit = defineEmits(['update:modelValue']);

const store = useStore();
const root = getCurrentInstance().proxy.$root;
const dialogContent = ref(null);
const open = ref(props.modelValue);
const loading = ref(false);
const error = ref('');
const links = ref([]);
const showAll = ref(false);
const revokingId = ref('');

const isAdmin = computed(() => !!store.state.config?.currentUserProfile?.isAdmin);

watch(() => props.modelValue, value => {
    open.value = value;
    if (value) load();
});
watch(open, value => emit('update:modelValue', value));

function absoluteUrl(url) {
    try {
        return new URL(url, window.location.origin).href;
    } catch {
        return url;
    }
}

function formatExpiry(expiresAt) {
    if (!expiresAt) return 'Бессрочно';
    const ts = Date.parse(expiresAt);
    return Number.isFinite(ts) ? `До ${new Date(ts).toLocaleString('ru')}` : 'Срок ограничен';
}

function formatDownloads(item) {
    const count = Number(item.downloadCount) || 0;
    return item.maxDownloads > 0
        ? `Скачиваний: ${count} / ${item.maxDownloads}`
        : `Скачиваний: ${count}`;
}

async function load() {
    loading.value = true;
    error.value = '';
    try {
        const result = await root.api.listShareLinks({all: isAdmin.value && showAll.value});
        links.value = Array.isArray(result?.links) ? result.links : [];
    } catch (e) {
        error.value = e?.message || 'Не удалось загрузить список ссылок';
    } finally {
        loading.value = false;
    }
}

async function copyLink(item) {
    const url = absoluteUrl(item.url);
    if (await copyTextToClipboard(url, dialogContent.value)) {
        root.notify.success('Ссылка скопирована');
    } else {
        root.notify.info(url);
    }
}

async function revoke(item) {
    if (revokingId.value) return;
    revokingId.value = item.id;
    try {
        await root.api.revokeShareLink(item.id);
        links.value = links.value.filter(row => row.id !== item.id);
        root.notify.success('Ссылка отозвана');
    } catch (e) {
        root.notify.error(e?.message || 'Не удалось отозвать ссылку');
    } finally {
        revokingId.value = '';
    }
}
</script>

<style scoped>
.share-manager {
    display: flex;
    flex-direction: column;
    gap: 12px;
}
.share-manager__toolbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
}
.share-manager__error {
    margin: 0;
    font-size: 13px;
    color: var(--q-negative, #d32f2f);
}
.share-manager__state {
    padding: 18px 8px;
    text-align: center;
    color: var(--app-muted);
    font-size: 14px;
}
.share-manager__list {
    display: flex;
    flex-direction: column;
    gap: 10px;
}
.share-manager__row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 12px 14px;
    border-radius: 12px;
    border: 1px solid var(--app-border);
    background: var(--app-surface-2);
}
.share-manager__meta {
    min-width: 0;
    flex: 1;
}
.share-manager__title {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
}
.share-manager__badge {
    font-size: 11px;
    font-weight: 700;
    padding: 2px 7px;
    border-radius: 999px;
    background: var(--app-surface);
    color: var(--app-primary);
    border: 1px solid var(--app-border);
}
.share-manager__meta small {
    display: block;
    margin-top: 4px;
    font-size: 12px;
    color: var(--app-muted);
}
.share-manager__actions {
    display: flex;
    align-items: center;
    gap: 2px;
    flex-shrink: 0;
}
</style>

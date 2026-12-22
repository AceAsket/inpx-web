<template>
    <DialogSurface v-model="open" variant="compact">
        <template #header>
            <span>{{ kind === 'shelf' ? 'Поделиться полкой' : 'Поделиться книгой' }}</span>
        </template>
        <div ref="dialogContent" class="share-dialog">
            <p class="share-dialog__caption">
                {{ title || (kind === 'shelf' ? 'Выбранная полка' : 'Выбранная книга') }}
            </p>
            <p class="share-dialog__hint">
                Любой человек с этой ссылкой сможет открыть и скачать {{ kind === 'shelf' ? 'книги с этой полки' : 'эту книгу' }} без входа в библиотеку.
                Ссылку можно отозвать в любой момент в профиле.
            </p>

            <div v-if="!createdLink" class="share-dialog__form">
                <q-select
                    v-model="ttlHours"
                    :options="ttlOptions"
                    label="Срок действия"
                    outlined
                    dense
                    emit-value
                    map-options
                />
                <q-input
                    v-model.number="maxDownloads"
                    class="share-dialog__counter"
                    type="number"
                    inputmode="numeric"
                    min="0"
                    max="1000"
                    outlined
                    dense
                    label="Лимит скачиваний (0 — без ограничений)"
                    @blur="clampMaxDownloads"
                >
                    <template #append>
                        <div class="share-dialog__stepper">
                            <q-btn
                                flat
                                dense
                                round
                                size="sm"
                                class="share-dialog__step-btn"
                                icon="la la-minus"
                                aria-label="Уменьшить лимит скачиваний"
                                :disable="normalizedMaxDownloads <= 0"
                                @click.stop.prevent="stepMaxDownloads(-1)"
                            />
                            <q-btn
                                flat
                                dense
                                round
                                size="sm"
                                class="share-dialog__step-btn"
                                icon="la la-plus"
                                aria-label="Увеличить лимит скачиваний"
                                :disable="normalizedMaxDownloads >= 1000"
                                @click.stop.prevent="stepMaxDownloads(1)"
                            />
                        </div>
                    </template>
                </q-input>
                <p v-if="error" class="share-dialog__error" role="alert">
                    {{ error }}
                </p>
                <div class="share-dialog__actions">
                    <q-btn flat no-caps label="Отмена" @click="open = false" />
                    <q-btn color="primary" unelevated no-caps icon="la la-link" label="Создать ссылку" :loading="busy" @click="createLink" />
                </div>
            </div>

            <div v-else class="share-dialog__result">
                <q-input
                    ref="linkInput"
                    :model-value="fullUrl"
                    readonly
                    outlined
                    dense
                    label="Публичная ссылка"
                    @focus="$event.target.select()"
                />
                <p class="share-dialog__meta">
                    {{ summaryText }}
                </p>
                <div class="share-dialog__actions">
                    <q-btn color="primary" unelevated no-caps icon="la la-copy" label="Копировать" @click="copyUrl()" />
                    <q-btn outline no-caps icon="la la-external-link-alt" label="Открыть" :href="fullUrl" target="_blank" rel="noopener noreferrer" />
                    <q-btn flat no-caps label="Новая ссылка" @click="reset" />
                </div>
            </div>
        </div>
    </DialogSurface>
</template>

<script setup>
import {ref, computed, watch, getCurrentInstance} from 'vue';
import DialogSurface from '../share/DialogSurface.vue';
import {copyTextToClipboard} from '../../share/utils';

const props = defineProps({
    modelValue: Boolean,
    kind: {type: String, default: 'book'},
    targetId: {type: String, default: ''},
    title: {type: String, default: ''},
});
const emit = defineEmits(['update:modelValue', 'created']);

const root = getCurrentInstance().proxy.$root;
const dialogContent = ref(null);
const linkInput = ref(null);
const open = ref(props.modelValue);
const ttlHours = ref(72);
const maxDownloads = ref(0);
const busy = ref(false);
const error = ref('');
const createdLink = ref(null);

const ttlOptions = [
    {label: '1 час', value: 1},
    {label: '24 часа', value: 24},
    {label: '3 дня', value: 72},
    {label: '7 дней', value: 168},
    {label: '30 дней', value: 720},
    {label: 'Бессрочно', value: 0},
];

watch(() => props.modelValue, value => {
    open.value = value;
    if (value) reset();
});
watch(open, value => emit('update:modelValue', value));

const fullUrl = computed(() => {
    if (!createdLink.value?.url) return '';
    try {
        return new URL(createdLink.value.url, window.location.origin).href;
    } catch {
        return createdLink.value.url;
    }
});

const summaryText = computed(() => {
    const link = createdLink.value;
    if (!link) return '';
    const parts = [];
    if (link.expiresAt) {
        parts.push(`Действует до ${new Date(link.expiresAt).toLocaleString('ru')}`);
    } else {
        parts.push('Бессрочная ссылка');
    }
    if (link.maxDownloads > 0) {
        parts.push(`лимит скачиваний: ${link.maxDownloads}`);
    }
    return parts.join(' · ');
});

const normalizedMaxDownloads = computed(() => {
    const value = Number(maxDownloads.value);
    if (!Number.isFinite(value)) return 0;
    return Math.max(0, Math.min(1000, Math.trunc(value)));
});

function clampMaxDownloads() {
    maxDownloads.value = normalizedMaxDownloads.value;
}

function stepMaxDownloads(delta) {
    maxDownloads.value = Math.max(0, Math.min(1000, normalizedMaxDownloads.value + delta));
}

function reset() {
    createdLink.value = null;
    error.value = '';
    busy.value = false;
}

async function createLink() {
    if (busy.value || !props.targetId) return;
    busy.value = true;
    error.value = '';
    try {
        const result = await root.api.createShareLink({
            kind: props.kind,
            targetId: props.targetId,
            title: props.title,
            ttlHours: ttlHours.value,
            maxDownloads: Math.max(0, Math.min(1000, Number(maxDownloads.value) || 0)),
        });
        createdLink.value = result.link || null;
        emit('created', createdLink.value);
        if (fullUrl.value) await copyUrl(true);
    } catch (e) {
        error.value = e?.message || 'Не удалось создать ссылку';
    } finally {
        busy.value = false;
    }
}

async function copyUrl(silentError = false) {
    if (!fullUrl.value) return;
    if (await copyTextToClipboard(fullUrl.value, dialogContent.value)) {
        root.notify.success('Ссылка скопирована в буфер обмена');
    } else if (!silentError) {
        linkInput.value?.select();
        root.notify.info('Скопируйте выделенную ссылку вручную');
    }
}
</script>

<style scoped>
.share-dialog {
    display: flex;
    flex-direction: column;
    gap: 12px;
}
.share-dialog__caption {
    margin: 0;
    font-weight: 600;
    font-size: 15px;
}
.share-dialog__hint,
.share-dialog__meta {
    margin: 0;
    font-size: 13px;
    color: var(--app-muted);
}
.share-dialog__form,
.share-dialog__result {
    display: flex;
    flex-direction: column;
    gap: 12px;
}
.share-dialog__error {
    margin: 0;
    font-size: 13px;
    color: var(--q-negative, #d32f2f);
}
.share-dialog__actions {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 8px;
}
.share-dialog__counter :deep(input[type="number"]::-webkit-inner-spin-button),
.share-dialog__counter :deep(input[type="number"]::-webkit-outer-spin-button) {
    -webkit-appearance: none;
    margin: 0;
}
.share-dialog__counter :deep(input[type="number"]) {
    appearance: textfield;
    -moz-appearance: textfield;
}
.share-dialog__stepper {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    margin-right: -4px;
}
.share-dialog__step-btn {
    color: var(--app-muted);
    transition: color 0.15s ease, background-color 0.15s ease;
}
.share-dialog__step-btn:hover:not([disabled]) {
    color: var(--app-text);
    background: var(--app-surface-2);
}
</style>

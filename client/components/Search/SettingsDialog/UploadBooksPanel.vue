<template>
    <section class="upload-books-panel" aria-label="Загрузка книг">
        <p class="upload-books-panel__hint">
            Загружайте файлы FB2, EPUB и FB2.ZIP (до 64 МБ) напрямую в локальный источник типа «папка».
            Архивы FB2.ZIP автоматически распаковываются в FB2.
        </p>

        <div v-if="!folderSources.length" class="upload-books-panel__empty" role="status">
            Нет активных источников типа «папка». Добавьте папку в разделе «Источники библиотеки», чтобы загружать книги через браузер.
        </div>

        <template v-else>
            <div class="upload-books-panel__fields">
                <q-select
                    v-model="selectedSourceId"
                    :options="sourceOptions"
                    label="Папка-источник"
                    outlined
                    dense
                    emit-value
                    map-options
                    :disable="uploading"
                />
                <q-input
                    v-model="subfolder"
                    outlined
                    dense
                    clearable
                    label="Подпапка (необязательно)"
                    placeholder="Например: Фантастика/Новое"
                    maxlength="200"
                    :disable="uploading"
                />
            </div>

            <q-checkbox
                v-model="autoReindex"
                dense
                class="q-mt-sm"
                label="Автоматически запустить переиндексацию после загрузки"
                :disable="uploading"
            />

            <div
                class="upload-books-panel__dropzone"
                :class="{'upload-books-panel__dropzone--over': dragOver, 'upload-books-panel__dropzone--busy': uploading}"
                role="button"
                tabindex="0"
                @click="pickFiles"
                @keydown.enter.prevent="pickFiles"
                @keydown.space.prevent="pickFiles"
                @dragover.prevent="dragOver = true"
                @dragleave.prevent="dragOver = false"
                @drop.prevent="onDrop"
            >
                <q-icon name="la la-cloud-upload-alt" size="32px" />
                <strong>Перетащите файлы сюда или нажмите для выбора</strong>
                <span>Поддерживаются .fb2, .epub, .fb2.zip</span>
                <input
                    ref="fileInput"
                    type="file"
                    multiple
                    accept=".fb2,.epub,.zip,.fb2.zip"
                    style="display: none"
                    @change="onInputChange"
                >
            </div>

            <div v-if="items.length" class="upload-books-panel__list">
                <div v-for="item in items" :key="item.id" class="upload-books-panel__item" :class="`upload-books-panel__item--${item.state}`">
                    <div class="upload-books-panel__item-main">
                        <span class="upload-books-panel__item-name">{{ item.name }}</span>
                        <small>{{ item.detail }}</small>
                    </div>
                    <q-spinner v-if="item.state === 'uploading'" size="18px" color="primary" />
                    <q-icon v-else-if="item.state === 'done'" name="la la-check-circle" color="positive" size="20px" />
                    <q-icon v-else-if="item.state === 'error'" name="la la-exclamation-circle" color="negative" size="20px" />
                </div>
            </div>
        </template>
    </section>
</template>

<script setup>
import {ref, computed, watch, getCurrentInstance} from 'vue';
import {useStore} from 'vuex';

const props = defineProps({
    sources: {type: Array, default: () => []},
});
const emit = defineEmits(['uploaded']);

const store = useStore();
const root = getCurrentInstance().proxy.$root;
const fileInput = ref(null);
const selectedSourceId = ref('');
const subfolder = ref('');
const autoReindex = ref(true);
const dragOver = ref(false);
const uploading = ref(false);
const items = ref([]);
let nextId = 1;

const folderSources = computed(() => {
    const raw = (props.sources && props.sources.length)
        ? props.sources
        : (store.state.config?.adminLibrarySources || []);
    return raw.filter(source => source && source.type === 'folder' && source.enabled !== false && !source.remote);
});

const sourceOptions = computed(() => folderSources.value.map(source => ({
    label: source.name ? `${source.name} (${source.id})` : source.id,
    value: source.id,
})));

watch(folderSources, list => {
    if (!list.length) {
        selectedSourceId.value = '';
    } else if (!list.some(source => source.id === selectedSourceId.value)) {
        selectedSourceId.value = list[0].id;
    }
}, {immediate: true});

function pickFiles() {
    if (uploading.value) return;
    fileInput.value?.click();
}

function onInputChange(event) {
    const files = Array.from(event.target?.files || []);
    if (event.target) event.target.value = '';
    if (files.length) uploadBatch(files);
}

function onDrop(event) {
    dragOver.value = false;
    if (uploading.value) return;
    const files = Array.from(event.dataTransfer?.files || []);
    if (files.length) uploadBatch(files);
}

async function uploadBatch(files) {
    if (uploading.value || !files.length) return;
    uploading.value = true;
    const batch = files.map(file => ({
        id: nextId++,
        file,
        name: file.name,
        state: 'pending',
        detail: 'В очереди…',
    }));
    items.value = [...batch, ...items.value].slice(0, 30);

    let successCount = 0;
    let reindexStarted = false;
    let reindexAttempted = false;
    try {
        const singleFile = batch.length === 1;
        for (let index = 0; index < batch.length; index++) {
            const entry = batch[index];
            const requestAutoReindex = singleFile && autoReindex.value;
            entry.state = 'uploading';
            entry.detail = 'Загрузка…';
            try {
                const result = await root.api.uploadAdminBook({
                    file: entry.file,
                    sourceId: selectedSourceId.value,
                    subfolder: subfolder.value || '',
                    autoReindex: requestAutoReindex,
                });
                entry.state = 'done';
                entry.detail = `Сохранено: ${result.uploaded?.relativePath || entry.name}`;
                successCount++;
                if (requestAutoReindex) {
                    reindexAttempted = true;
                    if (result.reindexStarted) reindexStarted = true;
                }
            } catch (error) {
                entry.state = 'error';
                entry.detail = error?.message || 'Ошибка загрузки';
            }
        }
        if (successCount > 0 && autoReindex.value && !reindexAttempted && typeof root.api.adminReindex === 'function') {
            try {
                const reindexResult = await root.api.adminReindex();
                reindexStarted = reindexResult?.started !== false;
            } catch (error) {
                root.notify.warning(error?.message || 'Книги загружены, но запустить переиндексацию не удалось.');
            }
        }
        if (successCount > 0) {
            const msg = reindexStarted
                ? `Загружено книг: ${successCount}. Переиндексация запущена.`
                : `Загружено книг: ${successCount}.`;
            root.notify.success(msg);
            emit('uploaded', {count: successCount, reindexStarted});
        }
    } finally {
        uploading.value = false;
    }
}
</script>

<style scoped>
.upload-books-panel__hint {
    margin: 0 0 12px;
    font-size: 13px;
    color: var(--app-muted);
}
.upload-books-panel__empty {
    padding: 12px 14px;
    border-radius: 10px;
    border: 1px dashed var(--app-border);
    color: var(--app-muted);
    font-size: 13px;
}
.upload-books-panel__fields {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(210px, 1fr));
    gap: 10px;
}
.upload-books-panel__dropzone {
    margin-top: 12px;
    padding: 20px 16px;
    border: 2px dashed var(--app-border);
    border-radius: 14px;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    text-align: center;
    cursor: pointer;
    transition: border-color 0.15s ease, background-color 0.15s ease;
}
.upload-books-panel__dropzone:hover,
.upload-books-panel__dropzone--over {
    border-color: var(--app-primary);
    background: var(--app-surface-2);
}
.upload-books-panel__dropzone--busy {
    opacity: 0.65;
    cursor: wait;
}
.upload-books-panel__dropzone span {
    font-size: 12px;
    color: var(--app-muted);
}
.upload-books-panel__list {
    margin-top: 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
}
.upload-books-panel__item {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 8px 12px;
    border-radius: 10px;
    border: 1px solid var(--app-border);
    background: var(--app-surface-2);
}
.upload-books-panel__item-main {
    min-width: 0;
    flex: 1;
}
.upload-books-panel__item-name {
    display: block;
    font-size: 13px;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
}
.upload-books-panel__item-main small {
    display: block;
    font-size: 12px;
    color: var(--app-muted);
    overflow-wrap: anywhere;
}
.upload-books-panel__item--error .upload-books-panel__item-main small {
    color: var(--q-negative, #d32f2f);
}
</style>

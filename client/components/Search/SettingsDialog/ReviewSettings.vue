<template>
    <section class="admin-mail-box q-pa-md q-mb-md">
        <h3 class="text-subtitle1 text-weight-bold q-ma-none">Отзывы в карточке книги</h3>
        <p v-if="!providers.enabled" class="q-mb-none">Внешние отзывы отключены на сервере. Отзывы из библиотеки остаются доступны.</p>
        <template v-else>
            <p class="q-mb-xs">Выберите доступные всем читателям сайты. Запрос отправляется при нажатии на название сайта.</p>
            <div class="row items-center q-gutter-x-md">
                <q-checkbox v-model="fantlab" label="FantLab" :disable="busy" />
                <q-checkbox v-model="litres" label="ЛитРес" :disable="busy" />
                <q-btn no-caps outline color="primary" label="Сохранить источники" :loading="busy"
                    :disable="fantlab === providers.fantlab && litres === providers.litres" @click="save" />
            </div>
            <p v-if="error" role="alert" class="text-negative">{{ error }}</p>
        </template>
    </section>
</template>
<script setup>
import {getCurrentInstance, ref} from 'vue';
const props = defineProps({providers:{type:Object, required:true}});
const root = getCurrentInstance().proxy.$root;
const fantlab = ref(props.providers.fantlab), litres = ref(props.providers.litres);
const busy = ref(false), error = ref('');
async function save() {
    busy.value = true;
    error.value = '';
    try {
        await root.api.updateSharedDiscoveryConfig({reviewsFantlab:fantlab.value, reviewsLitres:litres.value});
        await root.api.updateConfig();
        root.notify.success('Источники отзывов сохранены');
    } catch (e) { error.value = e.message; }
    finally { busy.value = false; }
}
</script>

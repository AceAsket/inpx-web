<template>
    <DialogSurface :model-value="modelValue" variant="book-image" @update:model-value="$emit('update:modelValue', $event)">
        <template #header>
            {{ label }}
        </template>
        <img v-if="src" :src="src" :alt="label" class="book-viewed-image" />
    </DialogSurface>
</template>

<script setup>
import DialogSurface from './DialogSurface.vue';

defineProps({
    modelValue: Boolean,
    src: {type: String, default: ''},
    label: {type: String, default: ''},
});
defineEmits(['update:modelValue']);
</script>

<style scoped>
.book-viewed-image {
    display: block;
    width: 100%;
    max-height: calc(100vh - 140px);
    max-height: calc(100dvh - 140px);
    object-fit: contain;
}
</style>

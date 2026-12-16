<!-- slide number, bottom right, on every slide but the covers -->
<template>
  <div
    v-if="$frontmatter.layout !== 'cover' && $page !== 1"
    class="absolute bottom-4 right-6 text-xs font-mono"
    style="color: #8a8d91"
  >
    {{ $page }} / {{ $nav.total }}
  </div>
</template>

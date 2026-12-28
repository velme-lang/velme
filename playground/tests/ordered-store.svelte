<script lang="ts">
  import { orderedStore as make } from "../../packages/svelte/index.ts";
  import * as stores from "../../packages/svelte/index.ts";
  const alias: (value: object, report: (error: unknown) => void) => unknown = stores.orderedStore;
  make({}, console.error);
  alias({}, console.error);
</script>

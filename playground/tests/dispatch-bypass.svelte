<script lang="ts">
  import { session } from "../state";
  const { dispatch } = session();
  const kind = "settings" as const;
  const event = { kind, theme: "dark", font: "Menlo", size: "20" } as const;
  dispatch(event);
</script>
<button on:click={() => dispatch({ kind: "settings", theme: "dark", font: "Menlo", size: "20" })}>Theme</button>
<button on:click={() => dispatch(event)}>Again</button>

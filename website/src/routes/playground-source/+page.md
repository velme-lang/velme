# The playground runs on Velme

In the [playground](https://play.velme.dev/), the cart and form previews run pure Velme goals in a separate Worker. The release lock pins the code they run. Editing the source in the editor leaves the live preview unchanged.

The goals return data and can ask the page to move focus or scroll. The page decides which requests to allow and shows check results, lock status and build approvals itself.

## Shopping cart

Add or remove an item and the cart updates its quantities and total.

[Source and tests](https://github.com/velme-lang/velme/blob/v0.5.1-alpha.1/examples/playground/cart.velme) · [Lock](https://github.com/velme-lang/velme/blob/v0.5.1-alpha.1/examples/playground/velme.lock)

## Form

When you commit a field, the form trims the text and checks that field for errors.

[Source and tests](https://github.com/velme-lang/velme/blob/v0.5.1-alpha.1/examples/playground/form.velme) · [Lock](https://github.com/velme-lang/velme/blob/v0.5.1-alpha.1/examples/playground/velme.lock)

## Settings

Each change to the theme, font or font size runs a Velme goal. Reloading the page restores the defaults.

[Source and tests](https://github.com/velme-lang/velme/blob/v0.5.1-alpha.1/examples/shell/settings.velme) · [Lock](https://github.com/velme-lang/velme/blob/v0.5.1-alpha.1/examples/shell/velme.lock)

## Layout

Resizing the editor runs a Velme goal that keeps its width between 30% and 70%. Reloading the page restores 55%.

[Source and tests](https://github.com/velme-lang/velme/blob/v0.5.1-alpha.1/examples/shell/layout.velme) · [Lock](https://github.com/velme-lang/velme/blob/v0.5.1-alpha.1/examples/shell/velme.lock)

## Panel

Choosing a tab runs a Velme goal that remembers it. The page shows the tab at once and may later open another, such as Run when a run starts. Reloading the page restores Check.

[Source and tests](https://github.com/velme-lang/velme/blob/v0.5.1-alpha.1/examples/shell/panel.velme) · [Lock](https://github.com/velme-lang/velme/blob/v0.5.1-alpha.1/examples/shell/velme.lock)

## Selection

Choosing a problem runs a Velme goal that remembers its row. The page moves the editor and highlights the row at once, and shows no row once the code or the report has changed. Reloading the page restores no selection.

[Source and tests](https://github.com/velme-lang/velme/blob/v0.5.1-alpha.1/examples/shell/selection.velme) · [Lock](https://github.com/velme-lang/velme/blob/v0.5.1-alpha.1/examples/shell/velme.lock)

# Frontend Rules

- Use the themed `Select` (`src/Select.tsx`) for every dropdown. Do not use a native `<select>`; `scripts/checks/no-native-select.sh` fails on it.
- Style with the CSS variables in `src/styles.css` (`--bg`, `--panel*`, `--ink`, `--muted`, `--line`, `--accent*`, `--radius`, `--fs*`). Do not hard-code colors.
- Show notices with `notify` / `notifyError` (floating toasts). Do not add banners that push the layout.
- Keep pure logic in `.ts` helpers with vitest tests next to them.

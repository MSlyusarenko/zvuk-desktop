# Сборка и участие в разработке

## Что нужно для сборки

- Windows 10 (1809+) или Windows 11 x64
- Rust (`stable-x86_64-pc-windows-msvc`)
- Visual Studio 2022 Build Tools (компонент `MSVC` и `Windows 10/11 SDK`, нужен `rc.exe` для компиляции ресурсов иконки)
- Системный `Microsoft Edge WebView2 Runtime`

## Проверка перед отправкой PR

```powershell
cargo test
cargo fmt --check
cargo clippy -- -D warnings
cargo build --release --locked
```

В отладочном режиме (`cargo run`) работают инструменты разработчика по `F12` (или с флагом `--devtools`). В `--release` они отключены на этапе компиляции.

## Ограничения по коду

- Не добавляйте фоновые циклы опроса с короткими `sleep` / `setInterval`. Цикл окна в `src/app.rs` работает через `ControlFlow::Wait` и просыпается только по системным событиям или разовым таймерам `ResourceGovernor`.
- Код с `unsafe` держим только в модулях системных вызовов Win32 и COM (`win32.rs`, `taskbar.rs`, `media.rs`, `webview.rs`, `blocker.rs`, `governor.rs`).
- Скрипт `assets/bridge.js` не должен запускаться нигде за пределами `https://*.zvuk.com`.
- Пулл-реквесты со скачиванием аудиопотоков в обход клиента, обходом подписки или вмешательством в DRM не принимаются.

## Ручная сборка релиза

Пока в репозитории не подключены облачные воркфлоу GitHub Actions, релиз собирается локально:

1. Обновите версию в `Cargo.toml` и список изменений в `CHANGELOG.md`.
2. Соберите чистый бинарник: `cargo clean`, затем `cargo test` и `cargo build --release --locked`.
3. Снимите хэш файла:
   ```powershell
   Get-FileHash .\target\release\zvuk-desktop.exe -Algorithm SHA256
   ```
4. Приложите `zvuk-desktop.exe` и `SHA256SUMS.txt` к релизу на GitHub.

*Не подключайте личные компьютеры в качестве `self-hosted` раннеров к публичным форкам и репозиториям на GitHub, так как сторонний PR сможет выполнить код в вашей системе.*

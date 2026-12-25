# File Picker

## Сборка для Windows 7 SP1 x64

Сборка выполняется на Linux. Понадобятся Bash, стабильный Rust из rustup
со штатным LLD и инструменты MinGW-w64 `x86_64-w64-mingw32-gcc` и
`x86_64-w64-mingw32-objdump`.

Из корня проекта выполни:

```bash
rustup target add --toolchain stable x86_64-pc-windows-gnu
RUSTUP_TOOLCHAIN=stable bash scripts/build-win7.sh
```

Готовый файл появится в `target/win7/file-picker.exe`. Скопируй его на
компьютер с Windows 7 SP1 x64 и запусти. Запуск на этой версии Windows
подтверждён.

Скрипт подключает реализации системных вызовов, доступные на Windows 7,
и отключает AccessKit, который добавляет зависимость от WinRT. Он использует
LLD и проверяет таблицы импорта и релокаций перед копированием готового файла
в `target/win7/`. Старый GNU ld добавлял ошибочные релокации для смещений
в локальной памяти потока (TLS). Из-за них приложение падало при запуске
с кодом `0xc0000005`.

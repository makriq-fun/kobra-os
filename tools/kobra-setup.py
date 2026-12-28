#!/usr/bin/env python3
"""Minimalist interactive setup wizard for Kobra OS (Anycubic Kobra 2 Pro)."""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import hashlib
import ipaddress
import json
import locale
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import textwrap
from typing import Callable, Iterable
import urllib.error
import urllib.request

REPO_ROOT = Path(__file__).resolve().parents[1]
EMMC_PY = REPO_ROOT / "firmware" / "emmc.py"
ROOT_ACCESS_DIR = REPO_ROOT / "tools" / "root-access"
BUILD_UPDATE_BIN = ROOT_ACCESS_DIR / "build_update_bin.py"
ROOTSHELL_C = ROOT_ACCESS_DIR / "rootshell.c"
ROOTSHELL_BIN = ROOT_ACCESS_DIR / "payload" / "opt" / "bin" / "rootshell"
PAYLOAD_DIR = ROOT_ACCESS_DIR / "payload"
MARKER_PAYLOAD_DIR = ROOT_ACCESS_DIR / "marker_payload"

QUALIFIED_KERNEL = "5.4.61-ab619"
QUALIFIED_STOCK_APP_SHA256 = (
    "d36e4ecf0117a523fcfe62daafe05252487f3d053bf6789dc068525b62119601"
)
QUALIFIED_BOARD = "trigorilla-spe-a-r528"

UPDATE_ARCHIVE = "kobra-fw-update.tar.gz"
UPDATE_CHECKSUM = "kobra-fw-update.sha256"
INSTALLER_FILES = (
    "kobra-boot.sh",
    "kobra-update.sh",
    "kobra-boot-ctl.sh",
    "kobra-provision.sh",
    "rc.local.kobra",
)

TEXTS: dict[str, dict[str, str]] = {
    "ru": {
        "subtitle": "Мастер установки · Anycubic Kobra 2 Pro (3.1.5)",
        "dry_run_badge": "DRY-RUN · изменения не применяются",
        "step_ssh": "SSH",
        "step_backup": "Бэкап",
        "step_usb": "USB",
        "step_provision": "Загрузчик",
        "step_boot": "Запуск",
        "status_heading": "Состояние",
        "status_ssh": "SSH-доступ",
        "status_pkg": "Пакет прошивки",
        "status_backup": "Бэкап eMMC",
        "status_usb": "USB-флешка",
        "status_boot": "Загрузчик и старт",
        "st_pending": "не настроен",
        "st_not_found": "не найден",
        "st_not_done": "не выполнен",
        "st_not_selected": "не выбрана",
        "st_waiting": "ожидает",
        "st_ready": "готов",
        "st_done": "готово",
        "menu_title": "Выберите действие",
        "menu_full": "Пройти всё по шагам (рекомендуется)",
        "menu_ssh": "Настроить SSH-ключ и проверить подключение",
        "menu_pkg": "Выбрать и проверить пакет прошивки",
        "menu_backup": "Снять и проверить бэкап eMMC",
        "menu_usb": "Подготовить USB-флешку",
        "menu_provision": "Установить загрузчик и выполнить пробный старт",
        "menu_bootstrap": "Собрать update.bin для первичного root (3.1.5)",
        "menu_quit": "Выход",
        "prompt_choice": "Номер",
        "invalid_choice": "Выберите один из доступных пунктов.",
        "cancelled": "Отменено. Ничего лишнего не изменено.",
        "yes_no_hint": "y/N",
        "yes_hint": "Y/n",
        "press_enter": "Нажмите Enter, чтобы продолжить…",
        "back_to_menu": "Enter — вернуться в меню",
        "ssh_title": "SSH-доступ к принтеру",
        "ssh_intro": (
            "Подключение по ключу нужно для бэкапа eMMC, установки загрузчика "
            "и первого пробного запуска."
        ),
        "ssh_ip_prompt": "IP-адрес принтера",
        "ssh_ip_invalid": "Введите корректный IPv4/IPv6-адрес или имя хоста.",
        "ssh_key_prompt": "Путь к SSH-ключу",
        "ssh_key_missing": "Ключ не найден: {path}",
        "ssh_key_generate": "Сгенерировать новый ключ ed25519?",
        "ssh_key_generated": "Создан ключ: {path}",
        "ssh_key_fingerprint": "Отпечаток: {fp}",
        "ssh_test_now": "Проверить подключение к root@{ip}?",
        "ssh_connecting": "Проверка подключения к root@{ip}…",
        "ssh_ok": "Подключение установлено ({kernel}, DSP найден, 3.1.5 подтверждена).",
        "ssh_ok_generic": "Подключение установлено ({detail}).",
        "ssh_hw_warn": "Плата или прошивка не совпадают с проверенной 3.1.5: {detail}",
        "ssh_fail": "Не удалось подключиться: {detail}",
        "ssh_fail_hint": (
            "Если root по SSH ещё не включён на стоке 3.1.5, откройте пункт "
            "«Собрать update.bin» в главном меню."
        ),
        "ssh_pubkey_hint": "Скопируйте этот публичный ключ в /root/.ssh/authorized_keys на принтере:",
        "ssh_port_2323_open": "Внимание: временный порт 2323 всё ещё открыт. Закройте его после настройки Dropbear.",
        "ssh_port_2323_closed": "Порт 2323 закрыт.",
        "pkg_title": "Пакет прошивки",
        "pkg_intro": (
            "Нужен каталог с kobra-fw-update.tar.gz, kobra-fw-update.sha256 "
            "и подкаталогом installer/ (например, result-update или распакованный релиз)."
        ),
        "pkg_prompt": "Каталог с пакетом",
        "pkg_found": "Найден пакет {version} ({path})",
        "pkg_sha_ok": "SHA-256 архива проверен: {sha}…",
        "pkg_bad": "Пакет не прошёл проверку: {reason}",
        "pkg_build_hint": "Собрать пакет: nix build .#update-package -o result-update",
        "backup_title": "Резервная копия eMMC",
        "backup_intro": (
            "Сохраните проверенный бэкап до любых изменений на принтере. "
            "Внутри есть данные Wi-Fi и ключи — храните каталог приватно, вне Git."
        ),
        "backup_dir_prompt": "Каталог для бэкапа",
        "backup_inside_repo": "Каталог должен находиться вне репозитория Git.",
        "backup_exists": "Каталог уже существует. Выберите новое имя.",
        "backup_confirm": "Снять бэкап eMMC с {ip} в {dest}?",
        "backup_skip_warn": "Шаг пропущен. Без бэкапа восстановление при сбое /overlay сложнее (UART/FEL).",
        "backup_running": "Снятие бэкапа eMMC (может занять несколько минут)…",
        "backup_verifying": "Проверка целостности бэкапа…",
        "backup_ok": "Бэкап сохранён и проверен: {dest}",
        "backup_fail": "Ошибка бэкапа: {reason}",
        "usb_title": "Подготовка USB-флешки",
        "usb_intro": "Файлы записываются атомарно с проверкой SHA-256. Диск не форматируется.",
        "usb_detected": "Найденные съёмные каталоги:",
        "usb_manual": "Указать путь вручную",
        "usb_path_prompt": "Путь к смонтированной флешке",
        "usb_path_bad": "Каталог не существует или недоступен для записи: {path}",
        "usb_mode_prompt": "Что записать на флешку?",
        "usb_mode_install": "Первая установка / обновление (архив + KOBRA_AUTO_UPDATE)",
        "usb_mode_recovery": "Аварийный откат на сток (KOBRA_RECOVERY_STOCK)",
        "usb_mode_uninstall": "Удаление загрузчика с сохранением данных (KOBRA_UNINSTALL)",
        "usb_confirm_copy": "Записать выбранные файлы в {dest}?",
        "usb_copying": "Запись и проверка SHA-256…",
        "usb_ok": "Флешка готова: {dest}",
        "usb_overwrite": "Перезаписать существующие файлы?",
        "usb_safe_eject": "Перед извлечением безопасно размонтируйте флешку.",
        "usb_marker_next": "Вставьте флешку в выключенный принтер и включите питание.",
        "prov_title": "Установка загрузчика и пробный запуск",
        "prov_intro": (
            "Установщик кладёт загрузчик только в /overlay. Заводской /rom, "
            "U-Boot, ядро и прошивка DSP не изменяются."
        ),
        "prov_printing": "Принтер сейчас печатает или стоит на паузе ({state}). Операция остановлена.",
        "prov_confirm": "Загрузить installer/ на root@{ip} и запустить kobra-provision.sh?",
        "prov_uploading": "Копирование installer/ на принтер…",
        "prov_running": "Запуск kobra-provision.sh…",
        "prov_ok": "Загрузчик установлен. Активный режим по-прежнему stock.",
        "prov_usb_step": (
            "Вставьте подготовленную флешку (с KOBRA_AUTO_UPDATE) в принтер "
            "и перезагрузите его, чтобы записать первый слот A. "
            "Прозвучат 1 короткий сигнал при старте и 2 при успехе."
        ),
        "prov_wait_usb": "Нажмите Enter после перезагрузки и загрузки стоковой прошивки…",
        "prov_check_status": "Проверка kobra-boot status…",
        "prov_trial_confirm": "Запросить одноразовый пробный запуск (kobra-boot once) и перезагрузить?",
        "prov_trial_ok": (
            "Запрошен одноразовый запуск. Следующее включение автоматически вернёт сток. "
            "Проверьте Mainsail (http://{ip}/), экран Atelier, Wi-Fi и хоминг."
        ),
        "prov_perm_confirm": (
            "Переключить принтер в постоянный режим Kobra OS (kobra-boot kobra)? "
            "Убедитесь, что вы проверили аварийный USB-откат (KOBRA_RECOVERY_STOCK)."
        ),
        "prov_perm_ok": "Включён постоянный режим Kobra OS.",
        "prov_perm_skipped": "Оставлен текущий безопасный режим. Включить позже: kobra-boot kobra",
        "prov_fail": "Ошибка при работе с принтером: {reason}",
        "bs_title": "Подготовка update.bin (первичный root на 3.1.5)",
        "bs_intro": (
            "Исходники лежат в tools/root-access/. Используйте только на своём "
            "принтере в доверенной сети и закройте порт 2323 сразу после настройки SSH."
        ),
        "bs_mode_prompt": "Какой update.bin собрать?",
        "bs_mode_marker": "Безопасный тест-маркер (пишет только ZIP_SLIP_OK.txt на флешку)",
        "bs_mode_root": "Bootstrap для временного root-shell на порту 2323",
        "bs_out_prompt": "Куда сохранить update.bin",
        "bs_no_rootshell": (
            "Не найден ARMv7-бинарник tools/root-access/payload/opt/bin/rootshell."
        ),
        "bs_compile_offer": "Собрать rootshell.c с помощью {cc}?",
        "bs_compile_hint": (
            "Соберите статический ARMv7-бинарник вручную:\n"
            "  arm-linux-gnueabihf-gcc -static -O2 tools/root-access/rootshell.c "
            "-o tools/root-access/payload/opt/bin/rootshell"
        ),
        "bs_ok": "Собран {path}",
        "bs_marker_next": "Скопируйте как update.bin на FAT32-флешку и вставьте в работающий принтер.",
        "bs_root_next": (
            "1. Скопируйте как update.bin на FAT32-флешку и вставьте в работающий принтер.\n"
            "2. Извлеките флешку и перезагрузите принтер.\n"
            "3. Подключитесь: nc <ip> 2323, установите Dropbear по ключу и закройте порт 2323."
        ),
        "need_tool": "Не найдена утилита: {tool}",
        "need_ssh": "Сначала настройте SSH-доступ (IP и ключ).",
        "need_pkg": "Сначала выберите корректный пакет прошивки.",
        "dry_run_cmd": "  dry-run $ {cmd}",
        "done_summary": "Готово",
        "done_next": "Если нужно откатиться на сток — пустой файл KOBRA_RECOVERY_STOCK на FAT32-флешке.",
    },
    "en": {
        "subtitle": "Setup Wizard · Anycubic Kobra 2 Pro (3.1.5)",
        "dry_run_badge": "DRY-RUN · no changes will be applied",
        "step_ssh": "SSH",
        "step_backup": "Backup",
        "step_usb": "USB",
        "step_provision": "Launcher",
        "step_boot": "Boot",
        "status_heading": "Status",
        "status_ssh": "SSH access",
        "status_pkg": "Firmware package",
        "status_backup": "eMMC backup",
        "status_usb": "USB drive",
        "status_boot": "Launcher & boot",
        "st_pending": "not configured",
        "st_not_found": "not found",
        "st_not_done": "not taken",
        "st_not_selected": "not selected",
        "st_waiting": "pending",
        "st_ready": "ready",
        "st_done": "done",
        "menu_title": "Choose an action",
        "menu_full": "Run guided setup (recommended)",
        "menu_ssh": "Set up SSH key and test connection",
        "menu_pkg": "Select and verify firmware package",
        "menu_backup": "Capture and verify eMMC backup",
        "menu_usb": "Prepare USB flash drive",
        "menu_provision": "Install launcher and run trial boot",
        "menu_bootstrap": "Build update.bin for initial root (3.1.5)",
        "menu_quit": "Quit",
        "prompt_choice": "Choice",
        "invalid_choice": "Please pick one of the listed options.",
        "cancelled": "Cancelled. Nothing else was changed.",
        "yes_no_hint": "y/N",
        "yes_hint": "Y/n",
        "press_enter": "Press Enter to continue…",
        "back_to_menu": "Enter — back to menu",
        "ssh_title": "SSH Access",
        "ssh_intro": (
            "Key-based SSH is required for the eMMC backup, launcher provisioning, "
            "and first trial boot."
        ),
        "ssh_ip_prompt": "Printer IP address",
        "ssh_ip_invalid": "Enter a valid IPv4/IPv6 address or hostname.",
        "ssh_key_prompt": "SSH private key path",
        "ssh_key_missing": "Key not found: {path}",
        "ssh_key_generate": "Generate a new ed25519 key?",
        "ssh_key_generated": "Created key: {path}",
        "ssh_key_fingerprint": "Fingerprint: {fp}",
        "ssh_test_now": "Test connection to root@{ip}?",
        "ssh_connecting": "Testing connection to root@{ip}…",
        "ssh_ok": "Connected ({kernel}, DSP present, factory 3.1.5 verified).",
        "ssh_ok_generic": "Connected ({detail}).",
        "ssh_hw_warn": "Hardware or firmware differs from qualified 3.1.5: {detail}",
        "ssh_fail": "Connection failed: {detail}",
        "ssh_fail_hint": (
            "If root SSH is not set up on stock 3.1.5 yet, use "
            "\"Build update.bin\" in the main menu."
        ),
        "ssh_pubkey_hint": "Add this public key to /root/.ssh/authorized_keys on the printer:",
        "ssh_port_2323_open": "Warning: temporary port 2323 is still open. Close it after enabling Dropbear.",
        "ssh_port_2323_closed": "Port 2323 is closed.",
        "pkg_title": "Firmware Package",
        "pkg_intro": (
            "Provide a directory with kobra-fw-update.tar.gz, kobra-fw-update.sha256, "
            "and installer/ (for example result-update or an unpacked release)."
        ),
        "pkg_prompt": "Package directory",
        "pkg_found": "Found package {version} ({path})",
        "pkg_sha_ok": "Archive SHA-256 verified: {sha}…",
        "pkg_bad": "Package check failed: {reason}",
        "pkg_build_hint": "Build it with: nix build .#update-package -o result-update",
        "backup_title": "eMMC Backup",
        "backup_intro": (
            "Take a verified backup before persistent changes. Backups contain Wi-Fi "
            "and keys — keep them private and outside Git."
        ),
        "backup_dir_prompt": "Backup destination directory",
        "backup_inside_repo": "Backup destination must be outside the Git repository.",
        "backup_exists": "Directory already exists. Choose a fresh path.",
        "backup_confirm": "Capture eMMC backup from {ip} to {dest}?",
        "backup_skip_warn": "Skipped. Without a backup, recovery from a damaged /overlay requires UART/FEL.",
        "backup_running": "Capturing eMMC backup (this may take a few minutes)…",
        "backup_verifying": "Verifying backup integrity…",
        "backup_ok": "Backup saved and verified: {dest}",
        "backup_fail": "Backup failed: {reason}",
        "usb_title": "USB Flash Drive",
        "usb_intro": "Files are written atomically and verified via SHA-256. Drives are never formatted.",
        "usb_detected": "Detected removable mounts:",
        "usb_manual": "Enter path manually",
        "usb_path_prompt": "Mounted USB directory",
        "usb_path_bad": "Directory does not exist or is not writable: {path}",
        "usb_mode_prompt": "What should be written to the drive?",
        "usb_mode_install": "First install / offline update (archive + KOBRA_AUTO_UPDATE)",
        "usb_mode_recovery": "Emergency stock recovery (KOBRA_RECOVERY_STOCK)",
        "usb_mode_uninstall": "Disable launcher, keep user data (KOBRA_UNINSTALL)",
        "usb_confirm_copy": "Write the selected files to {dest}?",
        "usb_copying": "Writing and verifying SHA-256…",
        "usb_ok": "USB drive ready: {dest}",
        "usb_overwrite": "Overwrite existing files?",
        "usb_safe_eject": "Safely eject/unmount the drive before removing it.",
        "usb_marker_next": "Plug the drive into the powered-off printer and power it on.",
        "prov_title": "Launcher & Trial Boot",
        "prov_intro": (
            "Installs the boot hook only in /overlay. Factory /rom, U-Boot, "
            "kernel, and DSP firmware remain untouched."
        ),
        "prov_printing": "Printer is currently printing or paused ({state}). Aborting.",
        "prov_confirm": "Upload installer/ to root@{ip} and run kobra-provision.sh?",
        "prov_uploading": "Uploading installer/ to printer…",
        "prov_running": "Running kobra-provision.sh…",
        "prov_ok": "Launcher installed. Active boot mode is still stock.",
        "prov_usb_step": (
            "Insert the prepared USB drive (with KOBRA_AUTO_UPDATE) and power-cycle "
            "the printer to stage slot A. Listen for 1 short beep on start and 2 on success."
        ),
        "prov_wait_usb": "Press Enter after the printer boots back into stock firmware…",
        "prov_check_status": "Checking kobra-boot status…",
        "prov_trial_confirm": "Request a one-shot trial boot (kobra-boot once) and reboot now?",
        "prov_trial_ok": (
            "One-shot boot queued. The next power cycle returns to stock automatically. "
            "Check Mainsail (http://{ip}/), Atelier UI, Wi-Fi, and homing."
        ),
        "prov_perm_confirm": (
            "Switch to persistent Kobra OS mode (kobra-boot kobra)? "
            "Confirm you already tested USB emergency recovery (KOBRA_RECOVERY_STOCK)."
        ),
        "prov_perm_ok": "Persistent Kobra OS mode enabled.",
        "prov_perm_skipped": "Kept current safe boot mode. Enable later with: kobra-boot kobra",
        "prov_fail": "Printer operation failed: {reason}",
        "bs_title": "Build update.bin (initial root on 3.1.5)",
        "bs_intro": (
            "Source-only helper using tools/root-access/. Run only on your own "
            "printer on a trusted LAN and close port 2323 immediately after SSH setup."
        ),
        "bs_mode_prompt": "Which update.bin to build?",
        "bs_mode_marker": "Safe read-only marker test (writes ZIP_SLIP_OK.txt to USB)",
        "bs_mode_root": "Root bootstrap payload (temporary shell on port 2323)",
        "bs_out_prompt": "Output path for update.bin",
        "bs_no_rootshell": "Missing ARMv7 binary: tools/root-access/payload/opt/bin/rootshell.",
        "bs_compile_offer": "Compile rootshell.c using {cc}?",
        "bs_compile_hint": (
            "Cross-compile a static ARMv7 binary manually:\n"
            "  arm-linux-gnueabihf-gcc -static -O2 tools/root-access/rootshell.c "
            "-o tools/root-access/payload/opt/bin/rootshell"
        ),
        "bs_ok": "Built {path}",
        "bs_marker_next": "Copy as update.bin to a FAT32 USB drive and insert into the running printer.",
        "bs_root_next": (
            "1. Copy as update.bin to a FAT32 USB drive and insert into the running printer.\n"
            "2. Remove the drive and reboot the printer.\n"
            "3. Connect via `nc <ip> 2323`, install key-only Dropbear, and close port 2323."
        ),
        "need_tool": "Required tool not found: {tool}",
        "need_ssh": "Configure SSH access (IP and key) first.",
        "need_pkg": "Select a valid firmware package first.",
        "dry_run_cmd": "  dry-run $ {cmd}",
        "done_summary": "Done",
        "done_next": "To return to stock anytime, boot with an empty KOBRA_RECOVERY_STOCK file on FAT32 USB.",
    },
}


def detect_lang(explicit: str | None = None) -> str:
    if explicit in ("ru", "en"):
        return explicit
    for var in ("LC_ALL", "LC_MESSAGES", "LANG"):
        val = os.environ.get(var, "").lower()
        if val.startswith("ru"):
            return "ru"
        if val.startswith("en"):
            return "en"
    try:
        loc = locale.getlocale()[0] or ""
        if loc.lower().startswith("ru"):
            return "ru"
    except ValueError:
        pass
    return "en"


class Style:
    """Minimal ANSI palette that turns off cleanly when piped or NO_COLOR is set."""

    def __init__(self, enabled: bool) -> None:
        self.enabled = enabled

    def _wrap(self, code: str, text: str) -> str:
        if not self.enabled:
            return text
        return f"\033[{code}m{text}\033[0m"

    def bold(self, text: str) -> str:
        return self._wrap("1", text)

    def dim(self, text: str) -> str:
        return self._wrap("2", text)

    def accent(self, text: str) -> str:
        return self._wrap("36", text)

    def ok(self, text: str) -> str:
        return self._wrap("32", text)

    def warn(self, text: str) -> str:
        return self._wrap("33", text)

    def err(self, text: str) -> str:
        return self._wrap("31", text)


@dataclass
class PackageInfo:
    directory: Path
    display_name: str
    archive: Path
    checksum_file: Path
    installer_dir: Path
    archive_sha256: str
    version: str
    board: str


@dataclass
class WizardState:
    ip: str | None = None
    ssh_key: Path | None = None
    ssh_ok: bool = False
    ssh_hw_qualified: bool = False
    package: PackageInfo | None = None
    backup_dir: Path | None = None
    usb_dir: Path | None = None
    provisioned: bool = False
    boot_mode: str | None = None


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def validate_host(value: str) -> bool:
    s = value.strip()
    if not s or any(ch.isspace() for ch in s):
        return False
    if s.startswith("-") or "/" in s or "@" in s or ":" in s:
        try:
            ipaddress.ip_address(s)
            return True
        except ValueError:
            return False
    try:
        ipaddress.ip_address(s)
        return True
    except ValueError:
        pass
    if len(s) > 253:
        return False
    labels = s.split(".")
    return all(
        re.fullmatch(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?", label)
        for label in labels
    )


def inspect_package(directory: Path) -> tuple[PackageInfo | None, str | None]:
    """Validate an update package directory and return (PackageInfo, error)."""
    raw_dir = directory.expanduser()
    display_name = raw_dir.name or str(raw_dir)
    d = raw_dir.resolve()
    archive = d / UPDATE_ARCHIVE
    checksum = d / UPDATE_CHECKSUM
    installer = d / "installer"
    if not d.is_dir():
        return None, f"not a directory: {d}"
    if not archive.is_file():
        return None, f"missing {UPDATE_ARCHIVE}"
    if not checksum.is_file():
        return None, f"missing {UPDATE_CHECKSUM}"
    if not installer.is_dir():
        return None, "missing installer/"
    for name in INSTALLER_FILES:
        if not (installer / name).is_file():
            return None, f"missing installer/{name}"

    expected_parts = checksum.read_text(encoding="utf-8", errors="replace").strip().split()
    if not expected_parts or not re.fullmatch(r"[0-9a-fA-F]{64}", expected_parts[0]):
        return None, f"invalid checksum in {UPDATE_CHECKSUM}"
    expected = expected_parts[0].lower()
    actual = sha256_file(archive)
    if actual != expected:
        return None, f"SHA-256 mismatch (expected {expected[:12]}…, got {actual[:12]}…)"

    version = "unknown"
    board = ""
    version_json = d / "version.json"
    if version_json.is_file():
        try:
            meta = json.loads(version_json.read_text(encoding="utf-8"))
            version = str(meta.get("version", "unknown"))
            board = str(meta.get("board", ""))
        except (OSError, json.JSONDecodeError):
            pass
    if board and board != QUALIFIED_BOARD:
        return None, f"unsupported board in version.json: {board}"

    return (
        PackageInfo(
            directory=d,
            display_name=display_name,
            archive=archive,
            checksum_file=checksum,
            installer_dir=installer,
            archive_sha256=actual,
            version=version,
            board=board or QUALIFIED_BOARD,
        ),
        None,
    )


def discover_packages(extra_roots: Iterable[Path] = ()) -> list[Path]:
    candidates = [
        REPO_ROOT / "result-update",
        Path.cwd() / "result-update",
        Path.cwd(),
        *extra_roots,
    ]
    seen: set[Path] = set()
    found: list[Path] = []
    for cand in candidates:
        raw = cand.expanduser()
        resolved = raw.resolve()
        if resolved in seen:
            continue
        seen.add(resolved)
        if (resolved / UPDATE_ARCHIVE).is_file() and (resolved / "installer").is_dir():
            found.append(raw)
    return found


def detect_usb_mounts(mounts_file: Path = Path("/proc/mounts")) -> list[tuple[Path, str]]:
    """Return likely removable USB mount points as (path, fstype)."""
    if not mounts_file.is_file():
        return []
    results: list[tuple[Path, str]] = []
    preferred_prefixes = ("/run/media/", "/media/", "/mnt/")
    allowed_fs = {"vfat", "exfat", "ext4", "ext3", "ext2", "ntfs", "ntfs3", "fuseblk"}
    seen: set[str] = set()
    try:
        lines = mounts_file.read_text(encoding="utf-8", errors="replace").splitlines()
    except OSError:
        return []
    for line in lines:
        parts = line.split()
        if len(parts) < 3:
            continue
        src, raw_target, fstype = parts[0], parts[1], parts[2]
        if fstype not in allowed_fs or not src.startswith("/dev/"):
            continue
        target = raw_target.replace("\\040", " ")
        if target in seen or not target.startswith(preferred_prefixes):
            continue
        p = Path(target)
        if p.is_dir():
            seen.add(target)
            results.append((p, fstype))
    return results


def is_inside_git_repo(path: Path) -> bool:
    """True when path lies inside this repository or any git work tree."""
    resolved = path.expanduser().resolve()
    try:
        if resolved.is_relative_to(REPO_ROOT):
            return True
    except AttributeError:
        pass
    check = resolved
    while not check.exists() and check != check.parent:
        check = check.parent
    res = subprocess.run(
        ["git", "-C", str(check), "rev-parse", "--git-dir"],
        capture_output=True,
        text=True,
    )
    return res.returncode == 0


def atomic_copy_verified(src: Path, dst: Path) -> str:
    """Copy src -> dst atomically via temp file + fsync + os.replace and verify SHA-256."""
    dst.parent.mkdir(parents=True, exist_ok=True)
    expected = sha256_file(src)
    fd, tmp_name = tempfile.mkstemp(prefix=".kobra-tmp-", dir=str(dst.parent))
    tmp = Path(tmp_name)
    try:
        with os.fdopen(fd, "wb") as out_f, src.open("rb") as in_f:
            for chunk in iter(lambda: in_f.read(1024 * 1024), b""):
                out_f.write(chunk)
            out_f.flush()
            os.fsync(out_f.fileno())
        os.replace(tmp, dst)
    except BaseException:
        tmp.unlink(missing_ok=True)
        raise
    actual = sha256_file(dst)
    if actual != expected:
        raise IOError(f"SHA-256 verification failed after copying {dst.name}")
    return actual


def atomic_touch(dst: Path) -> None:
    dst.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=".kobra-tmp-", dir=str(dst.parent))
    tmp = Path(tmp_name)
    try:
        with os.fdopen(fd, "wb") as f:
            f.flush()
            os.fsync(f.fileno())
        os.replace(tmp, dst)
    except BaseException:
        tmp.unlink(missing_ok=True)
        raise


def write_usb_files(
    usb_dir: Path,
    mode: str,
    package: PackageInfo | None = None,
    dry_run: bool = False,
) -> list[str]:
    """Write selected Kobra OS files to usb_dir; returns list of filenames written."""
    written: list[str] = []
    if mode == "install":
        if package is None:
            raise ValueError("package is required for install mode")
        targets = [
            (package.archive, usb_dir / UPDATE_ARCHIVE),
            (package.checksum_file, usb_dir / UPDATE_CHECKSUM),
        ]
        if not dry_run:
            for src, dst in targets:
                atomic_copy_verified(src, dst)
                written.append(dst.name)
            atomic_touch(usb_dir / "KOBRA_AUTO_UPDATE")
            written.append("KOBRA_AUTO_UPDATE")
        else:
            written = [UPDATE_ARCHIVE, UPDATE_CHECKSUM, "KOBRA_AUTO_UPDATE"]
    elif mode == "recovery":
        if not dry_run:
            atomic_touch(usb_dir / "KOBRA_RECOVERY_STOCK")
        written = ["KOBRA_RECOVERY_STOCK"]
    elif mode == "uninstall":
        if not dry_run:
            atomic_touch(usb_dir / "KOBRA_UNINSTALL")
        written = ["KOBRA_UNINSTALL"]
    else:
        raise ValueError(f"unknown USB mode: {mode}")

    if not dry_run and hasattr(os, "sync"):
        os.sync()
    return written


def check_moonraker_idle(ip: str, timeout: float = 2.0) -> tuple[bool, str]:
    """Return (is_safe, state). Unreachable Moonraker (stock mode) is treated as safe."""
    url = f"http://{ip}:7125/printer/objects/query?print_stats"
    try:
        with urllib.request.urlopen(url, timeout=timeout) as resp:
            data = json.loads(resp.read().decode("utf-8", errors="replace"))
        state = (
            data.get("result", {})
            .get("status", {})
            .get("print_stats", {})
            .get("state", "unknown")
        )
        if state in ("printing", "paused"):
            return False, state
        return True, state
    except (urllib.error.URLError, TimeoutError, OSError, json.JSONDecodeError):
        return True, "unreachable"


def check_tcp_port(ip: str, port: int, timeout: float = 1.5) -> bool:
    try:
        with socket.create_connection((ip, port), timeout=timeout):
            return True
    except OSError:
        return False


def format_cmd(cmd: list[str]) -> str:
    return " ".join(part if re.fullmatch(r"[A-Za-z0-9_./:=@-]+", part) else repr(part) for part in cmd)


def parse_probe_output(output: str) -> tuple[bool, bool, str]:
    """Parse remote probe stdout into (ok, hw_qualified, summary)."""
    lines = {line.split("=", 1)[0]: line.split("=", 1)[1].strip() for line in output.splitlines() if "=" in line}
    kernel = lines.get("kernel", "")
    dsp = lines.get("dsp", "")
    app_sha = lines.get("app_sha", "").split()[0] if lines.get("app_sha") else ""
    if kernel == QUALIFIED_KERNEL and dsp == "yes" and app_sha == QUALIFIED_STOCK_APP_SHA256:
        return True, True, kernel
    parts = [p for p in (kernel or "unknown kernel", "DSP ok" if dsp == "yes" else "no DSP") if p]
    if app_sha and app_sha != QUALIFIED_STOCK_APP_SHA256:
        parts.append(f"app_sha={app_sha[:12]}…")
    return True, False, ", ".join(parts)


class Wizard:
    def __init__(
        self,
        lang: str,
        dry_run: bool = False,
        state: WizardState | None = None,
        input_fn: Callable[[str], str] = input,
        out_fn: Callable[[str], None] = print,
        color: bool | None = None,
    ) -> None:
        self.lang = lang
        self.t = TEXTS[lang]
        self.dry_run = dry_run
        self.state = state or WizardState()
        self.input_fn = input_fn
        self.out_fn = out_fn
        if color is None:
            color = sys.stdout.isatty() and not os.environ.get("NO_COLOR")
        self.s = Style(color)
        self.width = 56

    # ── Minimalist UI primitives ────────────────────────────────────────────

    def emit(self, line: str = "") -> None:
        self.out_fn(line)

    def clear_gap(self) -> None:
        self.emit()

    def header(self, active_step: int | None = None) -> None:
        inner = self.width - 2
        title = "Kobra OS"
        sub = self.t["subtitle"]
        top = "╭" + "─" * inner + "╮"
        bot = "╰" + "─" * inner + "╯"
        pad1 = max(0, inner - 2 - len(title))
        pad2 = max(0, inner - 2 - len(sub))
        self.emit()
        self.emit(self.s.dim(top))
        self.emit(
            self.s.dim("│")
            + "  "
            + self.s.bold(self.s.accent(title))
            + " " * pad1
            + self.s.dim("│")
        )
        self.emit(
            self.s.dim("│")
            + "  "
            + self.s.dim(sub)
            + " " * pad2
            + self.s.dim("│")
        )
        self.emit(self.s.dim(bot))
        if self.dry_run:
            self.emit("  " + self.s.warn("• " + self.t["dry_run_badge"]))
        if active_step is not None:
            self.progress_bar(active_step)
        self.emit()

    def progress_bar(self, active_step: int) -> None:
        labels = [
            self.t["step_ssh"],
            self.t["step_backup"],
            self.t["step_usb"],
            self.t["step_provision"],
            self.t["step_boot"],
        ]
        parts: list[str] = []
        for idx, label in enumerate(labels, start=1):
            if idx < active_step:
                parts.append(self.s.ok(f"✓ {label}"))
            elif idx == active_step:
                parts.append(self.s.bold(self.s.accent(f"● {label}")))
            else:
                parts.append(self.s.dim(f"· {label}"))
        self.emit("  " + self.s.dim("  ").join(parts))

    def section(self, title: str, intro: str | None = None) -> None:
        self.emit("  " + self.s.bold(title))
        self.emit("  " + self.s.dim("─" * min(46, max(16, len(title) + 4))))
        if intro:
            for line in textwrap.wrap(intro, width=54):
                self.emit("  " + self.s.dim(line))
        self.emit()

    def ok(self, msg: str) -> None:
        self.emit("  " + self.s.ok("✓") + " " + msg)

    def warn(self, msg: str) -> None:
        self.emit("  " + self.s.warn("!") + " " + msg)

    def err(self, msg: str) -> None:
        self.emit("  " + self.s.err("×") + " " + msg)

    def info(self, msg: str) -> None:
        for line in msg.splitlines():
            self.emit("    " + self.s.dim(line))

    def ask(self, label: str, default: str | None = None) -> str:
        suffix = f" [{default}]" if default else ""
        prompt = f"  {self.s.accent('›')} {label}{self.s.dim(suffix)}: "
        raw = self.input_fn(prompt).strip()
        return raw if raw else (default or "")

    def confirm(self, label: str, default: bool = False) -> bool:
        hint = self.t["yes_hint"] if default else self.t["yes_no_hint"]
        raw = self.ask(f"{label} ({hint})").lower()
        if not raw:
            return default
        return raw in ("y", "yes", "д", "да")

    def pause(self, msg: str | None = None) -> None:
        self.emit()
        self.input_fn(f"  {self.s.dim(msg or self.t['press_enter'])}")

    def run_cmd(self, cmd: list[str], capture: bool = False) -> subprocess.CompletedProcess[str]:
        if self.dry_run:
            self.emit(self.s.dim(self.t["dry_run_cmd"].format(cmd=format_cmd(cmd))))
            return subprocess.CompletedProcess(cmd, 0, "", "")
        return subprocess.run(cmd, capture_output=capture, text=True)

    # ── Status overview & main menu ─────────────────────────────────────────

    def _status_rows(self) -> list[tuple[str, str, str]]:
        st = self.state
        if st.ssh_ok and st.ip:
            ssh_val, ssh_kind = f"root@{st.ip}", "ok"
        elif st.ip:
            ssh_val, ssh_kind = f"{st.ip} ({self.t['st_pending']})", "warn"
        else:
            ssh_val, ssh_kind = self.t["st_pending"], "dim"

        if st.package:
            pkg_val, pkg_kind = f"v{st.package.version} ({st.package.display_name})", "ok"
        else:
            pkg_val, pkg_kind = self.t["st_not_found"], "warn"

        if st.backup_dir:
            bk_val, bk_kind = st.backup_dir.name, "ok"
        else:
            bk_val, bk_kind = self.t["st_not_done"], "dim"

        if st.usb_dir:
            usb_val, usb_kind = str(st.usb_dir), "ok"
        else:
            usb_val, usb_kind = self.t["st_not_selected"], "dim"

        if st.boot_mode:
            boot_val, boot_kind = f"mode={st.boot_mode}", "ok"
        elif st.provisioned:
            boot_val, boot_kind = "mode=stock", "ok"
        else:
            boot_val, boot_kind = self.t["st_waiting"], "dim"

        return [
            (self.t["status_ssh"], ssh_val, ssh_kind),
            (self.t["status_pkg"], pkg_val, pkg_kind),
            (self.t["status_backup"], bk_val, bk_kind),
            (self.t["status_usb"], usb_val, usb_kind),
            (self.t["status_boot"], boot_val, boot_kind),
        ]

    def _color_kind(self, text: str, kind: str) -> str:
        if kind == "ok":
            return self.s.ok(text)
        if kind == "warn":
            return self.s.warn(text)
        return self.s.dim(text)

    def render_overview(self) -> None:
        self.header(active_step=None)
        self.emit("  " + self.s.bold(self.t["status_heading"]))
        for idx, (label, val, kind) in enumerate(self._status_rows(), start=1):
            marker = self.s.ok("✓") if kind == "ok" else self.s.dim(str(idx))
            self.emit(f"  {marker}  {label:<18} {self._color_kind(val, kind)}")
        self.emit()
        self.emit("  " + self.s.bold(self.t["menu_title"]))
        items = [
            ("1", self.t["menu_full"]),
            ("2", self.t["menu_ssh"]),
            ("3", self.t["menu_pkg"]),
            ("4", self.t["menu_backup"]),
            ("5", self.t["menu_usb"]),
            ("6", self.t["menu_provision"]),
            ("7", self.t["menu_bootstrap"]),
            ("q", self.t["menu_quit"]),
        ]
        for key, desc in items:
            self.emit(f"  {self.s.accent(f'[{key}]')} {desc}")
        self.emit()

    def auto_discover(self) -> None:
        if self.state.package is None:
            for cand in discover_packages():
                pkg, _ = inspect_package(cand)
                if pkg is not None:
                    self.state.package = pkg
                    break
        if self.state.ssh_key is None:
            for name in ("kobra_ed25519", "id_ed25519"):
                p = Path.home() / ".ssh" / name
                if p.is_file():
                    self.state.ssh_key = p
                    break

    # ── Steps ───────────────────────────────────────────────────────────────

    def step_ssh(self, guided: bool = False) -> bool:
        self.header(active_step=1 if guided else None)
        self.section(self.t["ssh_title"], self.t["ssh_intro"])

        while True:
            ip = self.ask(self.t["ssh_ip_prompt"], self.state.ip)
            if not ip:
                return False
            if validate_host(ip):
                self.state.ip = ip
                break
            self.err(self.t["ssh_ip_invalid"])

        default_key = str(self.state.ssh_key or (Path.home() / ".ssh" / "kobra_ed25519"))
        key_str = self.ask(self.t["ssh_key_prompt"], default_key)
        key_path = Path(key_str).expanduser()

        if not key_path.is_file():
            self.warn(self.t["ssh_key_missing"].format(path=key_path))
            if self.confirm(self.t["ssh_key_generate"], default=True):
                if not shutil.which("ssh-keygen") and not self.dry_run:
                    self.err(self.t["need_tool"].format(tool="ssh-keygen"))
                    return False
                if not self.dry_run:
                    key_path.parent.mkdir(parents=True, exist_ok=True)
                    os.chmod(key_path.parent, 0o700)
                res = self.run_cmd(
                    ["ssh-keygen", "-t", "ed25519", "-N", "", "-C", "kobra-os", "-f", str(key_path)]
                )
                if res.returncode != 0:
                    self.err("ssh-keygen failed")
                    return False
                self.ok(self.t["ssh_key_generated"].format(path=key_path))
            else:
                return False

        self.state.ssh_key = key_path
        pub_path = Path(f"{key_path}.pub")
        if pub_path.is_file():
            if shutil.which("ssh-keygen") and not self.dry_run:
                fp_res = subprocess.run(
                    ["ssh-keygen", "-lf", str(pub_path)],
                    capture_output=True,
                    text=True,
                )
                if fp_res.returncode == 0:
                    self.info(self.t["ssh_key_fingerprint"].format(fp=fp_res.stdout.strip()))
            self.info(self.t["ssh_pubkey_hint"])
            self.info(pub_path.read_text(encoding="utf-8", errors="replace").strip())
        self.emit()

        if not self.confirm(self.t["ssh_test_now"].format(ip=self.state.ip), default=True):
            return False

        if not shutil.which("ssh") and not self.dry_run:
            self.err(self.t["need_tool"].format(tool="ssh"))
            return False

        self.emit("  " + self.s.dim(self.t["ssh_connecting"].format(ip=self.state.ip)))
        probe = (
            "printf 'kernel=%s\\n' \"$(uname -r)\"; "
            "[ -c /dev/dsp_debug ] && echo dsp=yes || echo dsp=no; "
            "[ -r /rom/app/app ] && printf 'app_sha=%s\\n' \"$(sha256sum /rom/app/app)\""
        )
        cmd = [
            "ssh",
            "-T",
            "-i",
            str(key_path),
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=6",
            "-o",
            "StrictHostKeyChecking=accept-new",
            f"root@{self.state.ip}",
            probe,
        ]
        res = self.run_cmd(cmd, capture=True)
        if res.returncode != 0:
            detail = (res.stderr or res.stdout or f"exit {res.returncode}").strip()
            self.err(self.t["ssh_fail"].format(detail=detail))
            self.info(self.t["ssh_fail_hint"])
            return False

        if self.dry_run:
            self.state.ssh_ok = True
            self.state.ssh_hw_qualified = True
            self.ok(self.t["ssh_ok"].format(kernel=QUALIFIED_KERNEL))
        else:
            _, hw_ok, detail = parse_probe_output(res.stdout)
            self.state.ssh_ok = True
            self.state.ssh_hw_qualified = hw_ok
            if hw_ok:
                self.ok(self.t["ssh_ok"].format(kernel=detail))
            else:
                self.warn(self.t["ssh_hw_warn"].format(detail=detail))

            if check_tcp_port(self.state.ip, 2323):
                self.warn(self.t["ssh_port_2323_open"])
            else:
                self.ok(self.t["ssh_port_2323_closed"])
        return True

    def step_package(self) -> bool:
        self.header(active_step=None)
        self.section(self.t["pkg_title"], self.t["pkg_intro"])

        default_dir = (
            str(self.state.package.directory)
            if self.state.package
            else str(REPO_ROOT / "result-update")
        )
        while True:
            raw = self.ask(self.t["pkg_prompt"], default_dir)
            if not raw:
                return False
            pkg, reason = inspect_package(Path(raw))
            if pkg is not None:
                self.state.package = pkg
                self.ok(self.t["pkg_found"].format(version=pkg.version, path=pkg.directory))
                self.info(self.t["pkg_sha_ok"].format(sha=pkg.archive_sha256[:16]))
                return True
            self.err(self.t["pkg_bad"].format(reason=reason))
            self.info(self.t["pkg_build_hint"])
            default_dir = raw

    def step_backup(self, guided: bool = False) -> bool:
        self.header(active_step=2 if guided else None)
        self.section(self.t["backup_title"], self.t["backup_intro"])

        if not self.state.ip or not self.state.ssh_key:
            self.warn(self.t["need_ssh"])
            return False

        import datetime

        stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
        default_dest = str(Path.home() / "kobra-backups" / f"emmc-{stamp}")
        while True:
            raw = self.ask(self.t["backup_dir_prompt"], default_dest)
            if not raw:
                self.warn(self.t["backup_skip_warn"])
                return False
            dest = Path(raw).expanduser().resolve()
            if is_inside_git_repo(dest):
                self.err(self.t["backup_inside_repo"])
                continue
            if dest.exists():
                self.err(self.t["backup_exists"])
                continue
            break

        if not self.confirm(self.t["backup_confirm"].format(ip=self.state.ip, dest=dest), default=True):
            self.warn(self.t["backup_skip_warn"])
            return False

        known_hosts = Path.home() / ".ssh" / "known_hosts"
        with tempfile.NamedTemporaryFile("w", prefix="kobra-ssh-", delete=False) as tf:
            tf.write(
                textwrap.dedent(
                    f"""\
                    Host kobra-setup
                        HostName {self.state.ip}
                        User root
                        IdentityFile "{self.state.ssh_key}"
                        IdentitiesOnly yes
                        StrictHostKeyChecking yes
                        UserKnownHostsFile "{known_hosts}"
                    """
                )
            )
            ssh_cfg = Path(tf.name)
        try:
            os.chmod(ssh_cfg, 0o600)
            if not self.dry_run:
                dest.parent.mkdir(parents=True, exist_ok=True)
                os.chmod(dest.parent, 0o700)
            self.emit("  " + self.s.dim(self.t["backup_running"]))
            cap = self.run_cmd(
                [sys.executable, str(EMMC_PY), "capture", "kobra-setup", str(dest), "--ssh-config", str(ssh_cfg)]
            )
            if cap.returncode != 0:
                self.err(self.t["backup_fail"].format(reason=f"capture exit {cap.returncode}"))
                return False
            self.emit("  " + self.s.dim(self.t["backup_verifying"]))
            ver = self.run_cmd([sys.executable, str(EMMC_PY), "verify", str(dest)])
            if ver.returncode != 0:
                self.err(self.t["backup_fail"].format(reason=f"verify exit {ver.returncode}"))
                return False
            self.state.backup_dir = dest
            self.ok(self.t["backup_ok"].format(dest=dest))
            return True
        finally:
            ssh_cfg.unlink(missing_ok=True)

    def _choose_usb_dir(self) -> Path | None:
        mounts = detect_usb_mounts()
        if mounts:
            self.emit("  " + self.t["usb_detected"])
            for idx, (path, fs) in enumerate(mounts, start=1):
                self.emit(f"  {self.s.accent(f'[{idx}]')} {path} {self.s.dim(f'({fs})')}")
            self.emit(f"  {self.s.accent('[m]')} {self.t['usb_manual']}")
            pick = self.ask(self.t["prompt_choice"], "1").lower()
            if pick.isdigit() and 1 <= int(pick) <= len(mounts):
                return mounts[int(pick) - 1][0]
            if pick != "m":
                return None

        raw = self.ask(self.t["usb_path_prompt"], str(self.state.usb_dir) if self.state.usb_dir else None)
        if not raw:
            return None
        path = Path(raw).expanduser().resolve()
        if not path.is_dir() or (not self.dry_run and not os.access(path, os.W_OK)):
            self.err(self.t["usb_path_bad"].format(path=path))
            return None
        return path

    def step_usb(self, guided: bool = False) -> bool:
        self.header(active_step=3 if guided else None)
        self.section(self.t["usb_title"], self.t["usb_intro"])

        self.emit("  " + self.t["usb_mode_prompt"])
        self.emit(f"  {self.s.accent('[1]')} {self.t['usb_mode_install']}")
        self.emit(f"  {self.s.accent('[2]')} {self.t['usb_mode_recovery']}")
        self.emit(f"  {self.s.accent('[3]')} {self.t['usb_mode_uninstall']}")
        choice = self.ask(self.t["prompt_choice"], "1")
        mode_map = {"1": "install", "2": "recovery", "3": "uninstall"}
        if choice not in mode_map:
            self.err(self.t["invalid_choice"])
            return False
        mode = mode_map[choice]

        if mode == "install" and self.state.package is None:
            self.warn(self.t["need_pkg"])
            if not self.step_package():
                return False

        usb_dir = self._choose_usb_dir()
        if usb_dir is None:
            return False

        planned = (
            [UPDATE_ARCHIVE, UPDATE_CHECKSUM, "KOBRA_AUTO_UPDATE"]
            if mode == "install"
            else ["KOBRA_RECOVERY_STOCK"]
            if mode == "recovery"
            else ["KOBRA_UNINSTALL"]
        )
        existing = [name for name in planned if (usb_dir / name).exists()]
        if existing and not self.dry_run:
            self.warn(", ".join(existing))
            if not self.confirm(self.t["usb_overwrite"], default=False):
                return False

        if not self.confirm(self.t["usb_confirm_copy"].format(dest=usb_dir), default=True):
            return False

        try:
            self.emit("  " + self.s.dim(self.t["usb_copying"]))
            written = write_usb_files(
                usb_dir,
                mode=mode,
                package=self.state.package,
                dry_run=self.dry_run,
            )
            self.state.usb_dir = usb_dir
            self.ok(self.t["usb_ok"].format(dest=usb_dir))
            self.info(", ".join(written))
            self.info(self.t["usb_safe_eject"])
            if mode != "install":
                self.info(self.t["usb_marker_next"])
            return True
        except (OSError, ValueError) as exc:
            self.err(str(exc))
            return False

    def step_provision(self, guided: bool = False) -> bool:
        self.header(active_step=4 if guided else None)
        self.section(self.t["prov_title"], self.t["prov_intro"])

        if not self.state.ip or not self.state.ssh_key:
            self.warn(self.t["need_ssh"])
            return False
        if self.state.package is None:
            self.warn(self.t["need_pkg"])
            return False

        if not self.dry_run:
            safe, pstate = check_moonraker_idle(self.state.ip)
            if not safe:
                self.err(self.t["prov_printing"].format(state=pstate))
                return False

        if not self.confirm(self.t["prov_confirm"].format(ip=self.state.ip), default=False):
            return False

        if not (shutil.which("scp") and shutil.which("ssh")) and not self.dry_run:
            self.err(self.t["need_tool"].format(tool="ssh/scp"))
            return False

        ssh_opts = ["-i", str(self.state.ssh_key), "-o", "IdentitiesOnly=yes", "-o", "BatchMode=yes"]
        self.emit("  " + self.s.dim(self.t["prov_uploading"]))
        up = self.run_cmd(
            ["scp", "-r", *ssh_opts, str(self.state.package.installer_dir), f"root@{self.state.ip}:/tmp/installer"]
        )
        if up.returncode != 0:
            self.err(self.t["prov_fail"].format(reason="scp failed"))
            return False

        self.emit("  " + self.s.dim(self.t["prov_running"]))
        prov = self.run_cmd(
            ["ssh", *ssh_opts, f"root@{self.state.ip}", "sh /tmp/installer/kobra-provision.sh /tmp/installer"]
        )
        if prov.returncode != 0:
            self.err(self.t["prov_fail"].format(reason="kobra-provision.sh failed"))
            return False

        self.state.provisioned = True
        self.state.boot_mode = "stock"
        self.ok(self.t["prov_ok"])
        self.emit()

        if guided:
            self.header(active_step=5)
            self.section(self.t["step_boot"])

        for line in textwrap.wrap(self.t["prov_usb_step"], width=54):
            self.emit("  " + line)
        self.pause(self.t["prov_wait_usb"])

        self.emit("  " + self.s.dim(self.t["prov_check_status"]))
        st_res = self.run_cmd(["ssh", *ssh_opts, f"root@{self.state.ip}", "kobra-boot status"], capture=True)
        if st_res.stdout.strip():
            self.info(st_res.stdout.strip())

        if self.confirm(self.t["prov_trial_confirm"], default=False):
            tr = self.run_cmd(
                ["ssh", *ssh_opts, f"root@{self.state.ip}", "kobra-boot once && reboot"]
            )
            if tr.returncode != 0:
                self.err(self.t["prov_fail"].format(reason="trial boot failed"))
                return False
            self.ok(self.t["prov_trial_ok"].format(ip=self.state.ip))
            if self.confirm(self.t["prov_perm_confirm"], default=False):
                pm = self.run_cmd(["ssh", *ssh_opts, f"root@{self.state.ip}", "kobra-boot kobra"])
                if pm.returncode == 0:
                    self.state.boot_mode = "kobra"
                    self.ok(self.t["prov_perm_ok"])
                else:
                    self.err(self.t["prov_fail"].format(reason="kobra-boot kobra failed"))
            else:
                self.info(self.t["prov_perm_skipped"])
        else:
            self.info(self.t["prov_perm_skipped"])

        self.emit()
        self.ok(self.t["done_summary"])
        self.info(self.t["done_next"])
        return True

    def step_bootstrap(self) -> bool:
        self.header(active_step=None)
        self.section(self.t["bs_title"], self.t["bs_intro"])

        self.emit("  " + self.t["bs_mode_prompt"])
        self.emit(f"  {self.s.accent('[1]')} {self.t['bs_mode_marker']}")
        self.emit(f"  {self.s.accent('[2]')} {self.t['bs_mode_root']}")
        choice = self.ask(self.t["prompt_choice"], "1")
        if choice not in ("1", "2"):
            self.err(self.t["invalid_choice"])
            return False

        is_marker = choice == "1"
        default_out = str(
            Path.home() / "kobra-backups" / ("update_marker.bin" if is_marker else "update.bin")
        )
        out_path = Path(self.ask(self.t["bs_out_prompt"], default_out)).expanduser().resolve()

        if not is_marker and not ROOTSHELL_BIN.is_file():
            self.warn(self.t["bs_no_rootshell"])
            compiler = shutil.which("arm-linux-gnueabihf-gcc") or shutil.which("zig")
            if compiler:
                if self.confirm(self.t["bs_compile_offer"].format(cc=Path(compiler).name), default=True):
                    if not self.dry_run:
                        ROOTSHELL_BIN.parent.mkdir(parents=True, exist_ok=True)
                    if Path(compiler).name == "zig":
                        cc_cmd = [
                            compiler, "cc", "-target", "arm-linux-musleabihf",
                            "-static", "-O2", str(ROOTSHELL_C), "-o", str(ROOTSHELL_BIN),
                        ]
                    else:
                        cc_cmd = [
                            compiler, "-static", "-O2", str(ROOTSHELL_C), "-o", str(ROOTSHELL_BIN),
                        ]
                    res = self.run_cmd(cc_cmd)
                    if res.returncode != 0:
                        self.err("Compilation failed")
                        return False
                else:
                    return False
            else:
                self.info(self.t["bs_compile_hint"])
                return False

        if not shutil.which("openssl") and not self.dry_run:
            self.err(self.t["need_tool"].format(tool="openssl"))
            return False

        if not self.dry_run:
            out_path.parent.mkdir(parents=True, exist_ok=True)
        cmd = [
            sys.executable,
            str(BUILD_UPDATE_BIN),
            str(MARKER_PAYLOAD_DIR if is_marker else PAYLOAD_DIR),
            str(out_path),
        ]
        if is_marker:
            cmd.append("../")
        res = self.run_cmd(cmd)
        if res.returncode != 0:
            self.err("build_update_bin.py failed")
            return False

        self.ok(self.t["bs_ok"].format(path=out_path))
        self.info(self.t["bs_marker_next"] if is_marker else self.t["bs_root_next"])
        return True

    def run_guided(self) -> None:
        if not self.step_ssh(guided=True):
            return
        if self.state.package is None:
            if not self.step_package():
                return
        self.step_backup(guided=True)
        if not self.step_usb(guided=True):
            return
        self.step_provision(guided=True)

    def run_menu(self) -> int:
        self.auto_discover()
        while True:
            self.render_overview()
            choice = self.ask(self.t["prompt_choice"], "1").lower()
            if choice in ("q", "quit", "exit"):
                return 0
            if choice == "1":
                self.run_guided()
            elif choice == "2":
                self.step_ssh()
            elif choice == "3":
                self.step_package()
            elif choice == "4":
                self.step_backup()
            elif choice == "5":
                self.step_usb()
            elif choice == "6":
                self.step_provision()
            elif choice == "7":
                self.step_bootstrap()
            else:
                self.err(self.t["invalid_choice"])
                continue
            self.pause(self.t["back_to_menu"])


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Minimalist interactive setup wizard for Kobra OS."
    )
    parser.add_argument("--lang", choices=("ru", "en"), help="UI language (default: auto)")
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Preview commands without modifying files or contacting the printer",
    )
    parser.add_argument("--ip", help="Printer IP address or hostname")
    parser.add_argument("--key", type=Path, help="SSH private key path")
    parser.add_argument("--package", type=Path, help="Directory with update package")
    parser.add_argument("--usb", type=Path, help="Mounted USB directory")
    parser.add_argument(
        "--step",
        choices=("menu", "full", "ssh", "package", "backup", "usb", "provision", "bootstrap"),
        default="menu",
        help="Run a single step or open the main menu",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    lang = detect_lang(args.lang)
    state = WizardState(
        ip=args.ip,
        ssh_key=args.key.expanduser() if args.key else None,
        usb_dir=args.usb.expanduser() if args.usb else None,
    )
    if args.package:
        pkg, reason = inspect_package(args.package)
        if pkg is None:
            print(f"error: {reason}", file=sys.stderr)
            return 2
        state.package = pkg

    wizard = Wizard(lang=lang, dry_run=args.dry_run, state=state)
    wizard.auto_discover()
    try:
        if args.step == "menu":
            return wizard.run_menu()
        if args.step == "full":
            wizard.run_guided()
            return 0
        dispatch = {
            "ssh": wizard.step_ssh,
            "package": wizard.step_package,
            "backup": wizard.step_backup,
            "usb": wizard.step_usb,
            "provision": wizard.step_provision,
            "bootstrap": wizard.step_bootstrap,
        }
        return 0 if dispatch[args.step]() else 1
    except (KeyboardInterrupt, EOFError):
        print()
        print("  " + wizard.s.dim(wizard.t["cancelled"]))
        return 130


if __name__ == "__main__":
    raise SystemExit(main())

# 開発者向けガイド

利用者向けの機能・設定・Linuxの権限設定は[README](README.md)を参照してください。

## 開発環境

Node.js 24、npm、Rust stable、および各OSのTauri開発環境が必要です。WindowsではMSVCとWebView2、macOSではXcode Command Line Toolsを使用します。詳細は[Tauriの環境構築](https://v2.tauri.app/start/prerequisites/)を参照してください。

Ubuntu 24.04では、次のパッケージをインストールします。

```sh
sudo apt-get update
sudo apt-get install -y build-essential libwebkit2gtk-4.1-dev libgtk-3-dev \
  libayatana-appindicator3-dev libudev-dev libxdo-dev librsvg2-dev dbus-daemon
```

AppImageをUbuntu 24.04で作る場合は、linuxdeployがGTK入力メソッド用のツールを見つけられるように、次のディレクトリを `PATH` に加えます。GitHub Actionsでは設定済みです。

```sh
export PATH="/usr/lib/x86_64-linux-gnu/libgtk-3-0t64:$PATH"
```

## 開発と検証

リポジトリのルートで依存を取得します。

```sh
npm ci
```

主要なコマンドは次のとおりです。

```sh
# Tauriアプリを開発モードで起動
npm run tauri dev

# USBを使わずモック状態で起動し、詳細画面を開く
npm run tauri -- dev -- -- --mock --show

# Studioを起動して開発者ツールを表示する
npm run tauri -- dev -- -- --mock --show --studio-devtools

# Studio起動診断ログを記録する
npm run tauri -- dev -- -- --mock --show --studio-startup-log

# フロントエンドの型検査と本番ビルド
npm run check
npm run build

# 現在のRustホスト向けに、配布アプリへ含まれる依存だけを再生成
npm run licenses

# Rustのテスト
cargo test --manifest-path src-tauri/Cargo.toml --locked

# デスクトップアプリをビルド
npm run tauri build
```

Studio起動診断ログは、起動引数に `--studio-startup-log` を指定した場合のみ有効になります。Windowsでは `%APPDATA%\jp.sekigon.nemu-link-monitor\studio-startup.log` に出力されます。Studio要求、WebView生成、ページロード、CDC接続の段階を記録し、ログは1 MiBを超えると切り詰めます。固まった場合は、最後に記録された行を確認してください。RPC本文やUSBシリアル番号は記録しません。

`npm run check` は、Tauri command ACLの整合性チェックとSvelteの型検査を実行します。`scripts/check-tauri-acl.mjs` はフロントエンドの `invoke` 呼び出しをRustの `generate_handler!`、`tauri_build` のcommand一覧、各window capabilityの許可権限と照合します。新しいcommandを追加するときは、Rust handler、`src-tauri/build.rs`、該当capabilityの3箇所を更新してください。Studio専用commandは `studio.json`、Monitor画面で使うcommandは `monitor.json` に許可を追加します。

モックはUSBデバイスを開かず、左右のバッテリー・RSSI、片側切断、ドングル切断と再接続を約80秒周期で再現します。グラフには選択期間に合わせた合成バッテリー履歴を表示します。この履歴はアプリの保存データには書き込みません。低バッテリー通知を有効にしている場合、モックからも通知されます。`--show` は起動時に詳細画面を開きます。

### WSL2/WSLgで画面を確認する

Windows 11のWSLgが有効なWSL2では、Linux側のTauriウィンドウをWindowsデスクトップに表示できます。WSLgが設定する `DISPLAY=:0`、`WAYLAND_DISPLAY=wayland-0`、`XDG_RUNTIME_DIR=/mnt/wslg/runtime-dir` を使用してください。`DISPLAY` がWindowsホストのIPアドレスを指している場合は、シェル設定などで上書きされていないか確認します。

WSLgのランタイムディレクトリにはD-Busセッションバスがないため、このアプリは通常の起動ではトレイ初期化に失敗することがあります。`dbus-run-session` で一時的なセッションバスを作って起動してください。

```sh
npm ci
dbus-run-session -- npm run tauri -- dev -- -- --mock --show
```

`--mock` を指定するとUSB/HID機器を使わず画面を確認できます。実機のUSBデバッグは別途USBデバイスをWSLへ接続する設定が必要です。終了はアプリの終了メニュー、または起動したターミナルで `Ctrl+C` を押します。

`--mock-multi --show` で分割キーボードと単体キーボードの2台分を表示できます。モックの履歴は画面内で生成し、実機の履歴には書き込みません。

## 設定ファイル

アプリデータディレクトリの `settings.json` には、ルートに整数の `version`（現行は `1`）と `preferences` を保存します。電圧範囲・左右入れ替え・Studioポートは `preferences.profiles` のドングルID別に保持します。`primary` の空文字は巡回、`auto` はID順の先頭、ドングルIDは固定指定です。

`version` のない旧ファイルは読み込み時に変換します。第一ドングルが未確定の場合のみ、旧版の個別設定を `pendingFirstProfile` に保持して初回検出時に移します。未対応のバージョンやスキーマ不一致の場合は設定ファイルを上書きせず起動時にエラーを返します。

## 実装概要

- フロントエンドはSvelte 5、TypeScript、Vite、uPlotです。Rust側はTauri 2で、HID、CDC、トレイ、通知、設定保存を扱います。
- HIDはバッテリー残量と接続状態を取得します。左右のRSSIはドングルのUSB CDCを通したローカルStudio診断RPCから取得します。
- 詳細画面を閉じてもRust側の監視ワーカーは動き続けます。画面を開いたときに、選択中の期間に必要なバッテリー履歴を読み込みます。
- バッテリー履歴はアプリのデータディレクトリに `battery-history/<IDのUTF-8バイト列の16進表記>/YYYY-MM.jsonl` として保存します。専用スレッドが有界キューを受け取り、5分ごとと正常終了時にまとめて追記します。書き込みに失敗した未保存データはバッファに保持して再試行し、追記前に末尾の不完全レコードを修復します。
- 履歴は1分平均をもとにRAMへ記録し、約5分間隔とドングルの取り外し時に永続化します。未接続時のキャッシュ残量は新しい測定値として記録しません。期限切れの月ファイルは削除し、表示時には選択範囲だけを読み込みます。
- Studio Bridgeは公式Studioオリジンの専用WebViewに限ってCDCセッション操作を許可します。MonitorのRSSI診断は読み取り専用RPCを使います。

コードの主な配置先:

- `src/`: Monitor UI、設定画面、バッテリーグラフ
- `src-tauri/src/worker.rs`: HID監視、RSSI取得、状態更新
- `src-tauri/src/battery_history.rs`: JSONL履歴の保存・読み込み・保持期間管理
- `src-tauri/src/manager.rs`, `cdc.rs`, `bridge.rs`: CDC共有、Studio RPC、Studio Bridge
- `src-tauri/src/preferences.rs`: 設定の保存と読み込み

## ファームウェアとのインターフェース

| データ | 取得経路 |
| --- | --- |
| ドングル識別 | USB HID `1d50:615e`、Usage Page `ff00`、Usage `0001`。Feature GET `0x7e` の `NMLK` v1、Centralロールを照合 |
| 左右の残量と接続状態 | 同じFeature GETのバッテリーメタデータ v1。Source 0を左、Source 1を右として表示 |
| 左右のRSSI | USB CDC上のZMK Studio RPC。ローカル読み取り専用 `nemu-link/shared-diagnostics/link` |

HIDはFeature GETのみを使用します。MonitorのRSSI取得は読み取り専用で、無線測定セッション、キーボード側ownerへの呼び出し、設定書き込みは行いません。RSSI取得元はRustの [RssiSource](src-tauri/src/rssi.rs) を介して切り替えられます。

同じUSBシリアル番号に複数のCDCポートがある場合、Studioの応答を返すポートを使用します。設定でポートを固定できます。Studio診断はファームウェアのロック状態に従います。

## CIと配布

[GitHub Actions](.github/workflows/build.yml) は、プルリクエスト、ブランチへのpush、手動実行で各OSのテストとパッケージ作成を行います。対象はWindows x64（NSIS）、macOS IntelとApple Silicon（DMG）、Linux x64（DEB、AppImage）です。`v*` タグでは全OSの成果物をDraft Releaseにアップロードします。

### リリース手順

1. 必要な変更をコミットします。リリースWorkflowがタグから `package.json`、`src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json` と各ロックファイルのバージョンを自動設定します。
2. `npm ci`、`npm run check`、`npm run build`、`cargo test --manifest-path src-tauri/Cargo.toml --locked` を実行します。
3. `v<バージョン>` タグをpushします。GitHub ActionsがWindows x64、macOS Intel/Apple Silicon、Linux x64の成果物をビルドし、署名付きDraft Releaseを作成します。
4. Draft Releaseの各OS向け成果物、署名ファイル、`latest.json` を確認してからGitHub上で公開します。公開後、設定画面の更新確認と更新インストールを確認します。

リリース前にREADMEの機能・対応OS・インストール説明と、このガイドのビルド条件が実装およびWorkflowに一致することを確認してください。ライセンスはリポジトリの[LICENSE](LICENSE)を正とし、アプリ設定画面から本体と実際の配布アプリに含まれる依存ライブラリのライセンスを表示できます。依存ライセンス一覧はTauriのパッケージビルド時に対象OS向けに生成し、npmのproduction依存とCargoの通常依存だけを含めます。npm/Cargoの開発依存、Cargoのbuild/dev依存とproc-macroは含めません。

公開配布でWindows署名を有効にする場合は[TauriのWindows署名手順](https://v2.tauri.app/distribute/sign/windows/)を設定します。macOS配布にはDeveloper ID署名とnotarizationが必要です。[macOS署名手順](https://v2.tauri.app/distribute/sign/macos/)を参照してください。

自動更新はTauriの署名検証を使います。公開鍵とGitHub Releasesの `latest.json` URL は `src-tauri/tauri.conf.json` に設定し、リリース用の署名アーティファクトは `src-tauri/tauri.release.conf.json` で有効にします。`v*` タグをpushすると、Tauri Actionが署名付きパッケージと `latest.json` を含むDraft Releaseを作成します。

秘密鍵はリポジトリに追加せず、GitHub Actions Secret `TAURI_SIGNING_PRIVATE_KEY` に登録します。この環境で生成した鍵は `~/.tauri/nemu-link-monitor/monitor.key` にあります。GitHubリポジトリ作成後に、次のコマンドで登録できます。

```sh
gh secret set TAURI_SIGNING_PRIVATE_KEY --repo sekigon-gonnoc/nemu-link-monitor < ~/.tauri/nemu-link-monitor/monitor.key
```

秘密鍵は安全な場所にバックアップしてください。紛失すると、同じ公開鍵を設定済みのアプリへ更新を配信できなくなります。

デスクトップ用Studio Transportのソースは `config/nemu-link-studio-web-work` にあります。アプリ内StudioにTransport変更を反映するには、Studio配信先にも変更を反映する必要があります。

# nemu-link Monitor

nemu-link Monitorは、nemu-linkドングルに接続した左右のキーボードのバッテリー残量と接続状態、RSSIを表示するデスクトップアプリです。Windows、macOS、Linuxに対応しています。

開発環境の準備、ビルド、テスト、配布手順は[開発者向けガイド](DEVELOPMENT.md)を参照してください。

## 入手とインストール

配布元から利用OSとアーキテクチャに合うパッケージを入手してください。配布形式はWindows x64が `.exe` インストーラー、macOSがIntel/Apple Silicon別の `.dmg`、Linux x64が `.deb` または `.AppImage` です。

## 画面と機能

![nemu-link Monitorの画面例（グラフはサンプルデータ）](screenshots/monitor.png)

- トレイから詳細画面、設定、nemu-link Studioを開けます。詳細画面を閉じても、アプリはトレイに常駐して監視を続けます。
- 詳細画面には左右の接続状態とバッテリー残量を表示します。電波アイコンはRSSIが−50 dBm以上で3段階、−60 dBm以上で2段階、−70 dBm以上で1段階で表示されます。
- バッテリーグラフは1時間、6時間、24時間、7日、30日、90日、1年の範囲に切り替えられます。履歴は最長1年間保存されます。
- RSSIはドングルのStudio診断から取得します。RSSI診断が利用できない場合も、ドングルが対応していればバッテリー残量と接続状態を表示できます。

## 設定

設定画面では次の項目を変更できます。

- 表示言語とテーマ
- ログイン時の自動起動
- 低バッテリー通知の有効/無効と通知閾値
- 左右表示の入れ替え
- Studio診断からのRSSI取得とStudioポート
- 保存したバッテリー履歴の削除

Studioポートは通常、自動検出のまま使用してください。複数のCDCポートがある場合など、自動検出できないときは、同じドングルのStudio応答を返すポートを指定します。

## nemu-link Studio

トレイまたはMonitor画面の「Studioを開く」から、公式の[nemu-link Studio](https://nemu-link-studio.pages.dev/)を専用ウィンドウで開けます。Monitor内のStudioはドングルのUSB CDC接続を共有します。画面を閉じてもMonitorのRSSI監視は続きます。

ブラウザ版StudioのWeb Serialを使う場合は、トレイメニューからUSB CDCをブラウザに解放してください。ブラウザで切断した後、トレイからUSB CDC監視を再開できます。CDCを解放している間も、バッテリー残量と接続状態はUSB HIDから取得します。

Studio診断がロックされている場合は、Studioのロックを解除してください。診断に対応していないファームウェアやStudioポートが利用できない場合、RSSIは表示されません。

## 対応ファームウェアと表示データ

ドングルのバッテリー情報は、nemu-linkのVendor HID v1に対応したファームウェアから取得します。左右はドングルが報告するSource 0/1に基づきます。実際の左右と画面の左右が異なる場合は、設定の「左右を入れ替える」を有効にしてください。

左右のRSSIには、Studio対応ドングルの読み取り専用診断RPCを使います。Monitorはバッテリー電圧を取得・表示しません。残量はファームウェアが報告するパーセント値です。

未接続のキーボードに表示される残量は、最後に取得したキャッシュ値です。バッテリー履歴には、キーボードが接続中の値を新しい測定値として記録します。接続状態が変わった場合も履歴に記録します。

## Linuxで使う

LinuxではStatusNotifierItemに対応したデスクトップトレイを使用します。GNOMEではAppIndicatorを表示する拡張が必要な場合があります。トレイの操作方法はデスクトップ環境によって異なります。

一般ユーザーがドングルのHIDまたはCDCを開けない場合は、同梱のudevルールをインストールしてドングルを抜き差ししてください。

```sh
sudo install -m 0644 packaging/70-nemu-link-monitor.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
```

このルールはZMK既定のVID/PIDに一致する機器に適用されます。同じVID/PIDを使う他のZMK機器にも影響します。日本語が四角で表示される場合は、日本語フォントをインストールしてください。Ubuntuでは `fonts-noto-cjk` を利用できます。

## 更新

アプリの起動時に更新を確認します。この動作は設定画面の「アプリの更新」で切り替えられます。設定画面の「更新を確認」からも手動で確認できます。更新が見つかった場合は「ダウンロードして再起動」を選ぶと、署名を検証してインストールします。更新は公開済みの[GitHub Releases](https://github.com/sekigon-gonnoc/nemu-link-monitor/releases)から配信します。

## ライセンス

nemu-link MonitorはMIT Licenseで公開しています。アプリの設定画面では、本体のMIT Licenseに加えて、依存ライブラリごとのライセンス表記と同梱されているライセンス本文を確認できます。

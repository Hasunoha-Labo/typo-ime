# Typo IME

[English](README.md) · 日本語

Typo IMEはローマ字の打ち間違いから入力したかった日本語を推定する、開発中のiPhone用キーボードです。たとえば、`yoroshikuonehaidmaus` と打つと、第1候補に**よろしくおねがいします**が出ます。キーの位置、ローマ字の規則、Mozcの辞書を使い、端末内で変換します。

正しく打てたときはそのままにして、打ち直しを減らすことが目標です。手指を動かしにくい人の入力にどのくらい役立つかは、これから検証します。

## パソコンで変換を試す

Git、rustup、just、Bash、curl、unzipを用意してください。Rustは1.93.1を使います。初回はMozcとSCOWLから辞書のデータを取得し、変換に使う表を作ります。

```sh
git clone https://github.com/Hasunoha-Labo/typo-ime.git
cd typo-ime
just setup
just lexicon english
rust/target/debug/typo-ime decode yoroshikuonehaidmaus
just test
```

次は `yoroshikuonegaishimasu` と正しく打ったときの候補と比べてみてください。自動補正の目印は候補の横のアスタリスクです。[Rustの変換処理](rust/typo-ime/)が候補に順位を付けます。[コマンドライン版](rust/typo-ime-cli/)ならiPhoneがなくても試せます。

## キーボードをビルドする

Appleシリコン搭載のMacにXcodeをインストールし、上の準備を終えてから `just ios-build` を実行します。ビルドの対象はiOSシミュレータ用のアプリとキーボード拡張です。[Swiftで書いたキーボード](ios/Keyboard/)から[Cのインターフェース](rust/typo-ime-c/)を介してRustの処理を呼び出します。実機で使うには署名の設定が必要です。

## 開発用データでの結果

人工的に打ち間違いを加えた678件のうち、意図した読みが第1候補と一致したのは408件（60.2%）、上位3候補に含まれたのは521件（76.8%）でした。正しい入力339件のうち、自動補正が働いたのは0件です。漢字とひらがなで表記が違っても、読みが同じなら一致と数えます。

この数値は113文から作った[入力例](eval/data/synthetic.jsonl)と[保存済みの変換結果](eval/parity/python-dev.jsonl)を照合したものです。[誤りの数ごとの集計](https://github.com/Hasunoha-Labo/research/blob/main/typo-ime/README.ja.md)も公開しています。上のテストでは現在の変換処理を確認できます。

公開版は開発時のコミット `4e558da` をもとにしています。個人の打鍵記録、追加学習用のTatoebaの例文とそこから作る言語モデルは含みません。[辞書やライブラリのライセンス](ios/App/Licenses/)もご覧ください。

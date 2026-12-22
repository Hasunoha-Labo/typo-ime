import UIKit

final class EmojiPanelView: UIView, UICollectionViewDataSource, UICollectionViewDelegate, UIGestureRecognizerDelegate {
    private static let catalogTask = Task.detached(priority: .utility) { EmojiCatalog.bundled() }

    static func prewarm() { _ = catalogTask }

    var onInsert: (String) -> Void = { _ in }
    var onReturn: () -> Void = {}

    private let language: String
    private let title = UILabel()
    private let toolbar = UIStackView()
    private let flow = UICollectionViewFlowLayout()
    private let grid: UICollectionView
    private var categoryButtons: [UIButton] = []
    private var catalog: EmojiCatalog?
    private var usage = EmojiUsage()
    private var frequent: [Emoji] = []
    private var category = EmojiCategory.people
    private var pendingJump: EmojiCategory?
    private var holdStart: CGPoint?
    var onFirstScreen: () -> Void = {}
    private var firstScreenPending = false
    private(set) var failedDraws = 0
    private var toneOverlay: UIControl?
    private var toneButtons: [UIButton] = []

    init(language: String, configureBackspace: (UIButton) -> Void) {
        self.language = language
        grid = UICollectionView(frame: .zero, collectionViewLayout: flow)
        super.init(frame: .zero)
        backgroundColor = UIColor(white: 0.5, alpha: 0.001)
        flow.scrollDirection = .horizontal
        flow.minimumInteritemSpacing = 0
        flow.minimumLineSpacing = 0
        flow.sectionInset = UIEdgeInsets(top: 0, left: 6, bottom: 0, right: 6)
        grid.backgroundColor = .clear
        grid.contentInsetAdjustmentBehavior = .never
        grid.showsHorizontalScrollIndicator = false
        grid.topEdgeEffect.isHidden = true
        grid.bottomEdgeEffect.isHidden = true
        grid.isPrefetchingEnabled = false
        grid.dataSource = self
        grid.delegate = self
        grid.register(EmojiCell.self, forCellWithReuseIdentifier: "emoji")
        let hold = UILongPressGestureRecognizer(target: self, action: #selector(heldEmoji))
        hold.delegate = self
        grid.addGestureRecognizer(hold)
        let tap = UITapGestureRecognizer(target: self, action: #selector(tappedEmoji))
        tap.cancelsTouchesInView = false
        tap.require(toFail: hold)
        grid.addGestureRecognizer(tap)
        title.font = .systemFont(ofSize: 12, weight: .semibold)
        title.textColor = Palette.ink
        title.accessibilityTraits = .header
        toolbar.alignment = .fill
        addSubview(title)
        addSubview(grid)
        addSubview(toolbar)

        let back = key(title: language == "ja" ? "あいう" : "ABC", label: language == "ja" ? "文字に戻る" : "Return to typing")
        back.addAction(UIAction { [weak self] _ in self?.onReturn() }, for: .touchUpInside)
        toolbar.addArrangedSubview(back)
        back.widthAnchor.constraint(equalToConstant: 51).isActive = true

        let categories = UIStackView()
        categories.distribution = .fillEqually
        toolbar.addArrangedSubview(categories)
        for item in EmojiCategory.allCases {
            let button = key(symbol: item.symbol, label: name(of: item))
            button.addAction(UIAction { [weak self] _ in self?.chooseCategory(item) }, for: .touchUpInside)
            categoryButtons.append(button)
            categories.addArrangedSubview(button)
        }

        let erase = key(symbol: "delete.left", label: language == "ja" ? "削除" : "Delete")
        configureBackspace(erase)
        toolbar.addArrangedSubview(erase)
        erase.widthAnchor.constraint(equalToConstant: 43).isActive = true
        updateCategory(.people)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    func prepareToShow() {
        // Start at the leading edge before reloading, while UIKit cannot draw the old viewport.
        grid.setContentOffset(.zero, animated: false)
        firstScreenPending = true
        failedDraws = 0
        dismissTones()
        usage = .load()
        refreshFrequent()
        pendingJump = frequent.isEmpty ? .people : .frequent
        setNeedsLayout()
        if catalog == nil {
            let task = Self.catalogTask
            Task { [weak self] in
                let catalog = await task.value
                guard let self, self.catalog == nil else { return }
                self.catalog = catalog
                refreshFrequent()
                pendingJump = frequent.isEmpty ? .people : .frequent
                setNeedsLayout()
            }
        }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard bounds.width > 0, bounds.height > 72 else { return }
        title.frame = CGRect(x: 12, y: 4, width: bounds.width - 24, height: 20)
        let toolbarHeight: CGFloat = bounds.height < 200 ? 35 : 41
        toolbar.frame = CGRect(x: 6, y: bounds.height - toolbarHeight - 4, width: bounds.width - 12, height: toolbarHeight)
        let gridFrame = CGRect(x: 0, y: 25, width: bounds.width, height: toolbar.frame.minY - 28)
        let rows = CGFloat(EmojiGrid.rowCount(for: gridFrame.height))
        let itemSize = CGSize(width: 46, height: floor(gridFrame.height / rows))
        if itemSize != flow.itemSize {
            dismissTones()
            if pendingJump == nil { pendingJump = category }
            flow.itemSize = itemSize
        }
        grid.frame = gridFrame
        if let target = pendingJump {
            pendingJump = nil
            jump(to: target)
        }
        if firstScreenPending, catalog != nil {
            grid.layoutIfNeeded()
            if !grid.visibleCells.isEmpty {
                firstScreenPending = false
                onFirstScreen()
            }
        }
    }

    private func key(title: String? = nil, symbol: String? = nil, label: String) -> UIButton {
        var config = UIButton.Configuration.plain()
        config.title = title
        config.image = symbol.flatMap { UIImage(systemName: $0) }
        config.preferredSymbolConfigurationForImage = .init(pointSize: 14, weight: .medium)
        config.contentInsets = .zero
        config.baseForegroundColor = Palette.ink
        config.cornerStyle = .fixed
        config.background.cornerRadius = 6
        let button = UIButton(configuration: config)
        button.accessibilityLabel = label
        return button
    }

    private func name(of category: EmojiCategory) -> String {
        language == "ja" ? category.titles.ja : category.titles.en
    }

    private func items(in section: Int) -> [Emoji] {
        let item = EmojiCategory.allCases[section]
        return item == .frequent ? frequent : catalog?[item] ?? []
    }

    private func refreshFrequent() {
        frequent = usage.frequent.compactMap { catalog?[$0] }
        categoryButtons.first?.isEnabled = !frequent.isEmpty
        grid.reloadData()
    }

    private func chooseCategory(_ category: EmojiCategory) {
        if category == .frequent { refreshFrequent() }
        jump(to: category)
    }

    private func jump(to category: EmojiCategory) {
        let section = EmojiCategory.allCases.firstIndex(of: category)!
        grid.layoutIfNeeded()
        if !items(in: section).isEmpty {
            grid.scrollToItem(at: IndexPath(item: 0, section: section), at: .left, animated: false)
        }
        updateCategory(category)
    }

    private func updateCategory(_ category: EmojiCategory) {
        self.category = category
        title.text = name(of: category)
        for (item, button) in zip(EmojiCategory.allCases, categoryButtons) {
            button.configuration?.background.backgroundColor = item == category ? Palette.key : .clear
            button.accessibilityTraits = item == category ? [.button, .selected] : .button
        }
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        // A column that's mostly off the left edge no longer supplies the heading.
        let leading = grid.bounds.minX + flow.itemSize.width / 2
        let section = grid.indexPathsForVisibleItems.filter {
            (grid.layoutAttributesForItem(at: $0)?.frame.maxX ?? 0) > leading
        }.map(\.section).min()
        guard let section else { return }
        let shown = EmojiCategory.allCases[section]
        if shown != category { updateCategory(shown) }
    }

    func numberOfSections(in collectionView: UICollectionView) -> Int { EmojiCategory.allCases.count }

    func collectionView(_ collectionView: UICollectionView, numberOfItemsInSection section: Int) -> Int {
        items(in: section).count
    }

    private func item(at index: IndexPath) -> Emoji {
        let base = items(in: index.section)[index.item]
        guard index.section != 0 else { return base }
        return catalog?[usage.preferredText(for: base.text)] ?? base
    }

    func collectionView(_ collectionView: UICollectionView, cellForItemAt indexPath: IndexPath) -> UICollectionViewCell {
        let cell = collectionView.dequeueReusableCell(withReuseIdentifier: "emoji", for: indexPath) as! EmojiCell
        configure(cell, at: indexPath)
        return cell
    }

    private func configure(_ cell: EmojiCell, at index: IndexPath) {
        let emoji = item(at: index)
        if cell.show(emoji, size: min(32, flow.itemSize.height * 0.84), scale: max(1, traitCollection.displayScale)) {
            failedDraws += 1
        }
        cell.activate = { [weak self] in self?.onInsert(emoji.text) }
        cell.accessibilityCustomActions = nil
        if catalog?.hasToneChoices(for: emoji.text) == true {
            let name = language == "ja" ? "肌の色を選ぶ" : "Choose a skin tone"
            cell.accessibilityCustomActions = [UIAccessibilityCustomAction(name: name) { [weak self, weak cell] _ in
                guard let self, let cell else { return false }
                return showTones(for: emoji, at: cell.convert(cell.bounds, to: self))
            }]
        }
    }

    func collectionView(_ collectionView: UICollectionView, didEndDisplaying cell: UICollectionViewCell, forItemAt indexPath: IndexPath) {
        (cell as? EmojiCell)?.releaseImage()
    }

    func releaseImages() {
        firstScreenPending = false
        dismissTones()
        for cell in grid.visibleCells { (cell as? EmojiCell)?.releaseImage() }
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: false)
    }

    private func cellIndex(at point: CGPoint) -> IndexPath? {
        EmojiGrid.item(
            at: point, in: grid.bounds, visibleItems: grid.indexPathsForVisibleItems,
            contentWidth: grid.contentSize.width,
            leftInset: flow.sectionInset.left, rightInset: flow.sectionInset.right,
            sectionCount: EmojiCategory.allCases.count, itemCount: { items(in: $0).count },
            frameForItem: { grid.layoutAttributesForItem(at: $0)?.frame }
        )
    }

    @objc private func tappedEmoji(_ gesture: UITapGestureRecognizer) {
        guard let index = cellIndex(at: gesture.location(in: grid)) else { return }
        onInsert(item(at: index).text)
    }

    func didInsert(_ text: String) {
        guard let catalog else { return }
        UIDevice.current.playInputClick()
        let base = catalog.base(of: text)
        usage.inserted(text, base: base)
        usage.save()
        categoryButtons.first?.isEnabled = true
        for index in grid.indexPathsForVisibleItems where index.section != 0 {
            if items(in: index.section)[index.item].text == base, let cell = grid.cellForItem(at: index) as? EmojiCell {
                configure(cell, at: index)
            }
        }
    }

    override func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        guard let index = cellIndex(at: gestureRecognizer.location(in: grid)) else { return false }
        return catalog?.hasToneChoices(for: item(at: index).text) == true
    }

    @objc private func heldEmoji(_ gesture: UILongPressGestureRecognizer) {
        switch gesture.state {
        case .began:
            guard let index = cellIndex(at: gesture.location(in: grid)),
                  let cell = grid.cellForItem(at: index) else { return }
            if showTones(for: item(at: index), at: cell.convert(cell.bounds, to: self)) {
                holdStart = gesture.location(in: self)
            }
        case .changed, .ended:
            guard let holdStart else { return }
            let point = gesture.location(in: self)
            let moved = hypot(point.x - holdStart.x, point.y - holdStart.y) >= 10
            let active = moved ? toneButtons.first { $0.bounds.contains(gesture.location(in: $0)) } : nil
            for button in toneButtons { button.isHighlighted = button === active }
            if gesture.state == .ended {
                self.holdStart = nil
                active?.sendActions(for: .touchUpInside)
            }
        case .cancelled, .failed:
            dismissTones()
        default:
            break
        }
    }

    private func showTones(for emoji: Emoji, at source: CGRect) -> Bool {
        let choices = catalog?.toneChoices(for: emoji.text) ?? []
        guard !choices.isEmpty else { return false }
        dismissTones()

        let overlay = UIControl(frame: bounds)
        overlay.addAction(UIAction { [weak self] _ in self?.dismissTones() }, for: .touchUpInside)
        let columns = min(choices.count, choices.count > 6 ? 7 : 6)
        let rows = (choices.count + columns - 1) / columns
        let side = min(42, (bounds.width - 20) / CGFloat(columns), (bounds.height - 14) / CGFloat(rows))
        let size = CGSize(width: side * CGFloat(columns) + 8, height: side * CGFloat(rows) + 8)
        let x = min(max(source.midX - size.width / 2, 4), bounds.width - size.width - 4)
        let above = source.minY - size.height - 4
        let below = source.maxY + 4
        let y = above >= 3 ? above : min(below, bounds.height - size.height - 3)
        let bubble = UIView(frame: CGRect(origin: CGPoint(x: x, y: y), size: size))
        bubble.backgroundColor = Palette.key
        bubble.layer.cornerRadius = 10
        bubble.layer.shadowOpacity = 0.26
        bubble.layer.shadowRadius = 7
        bubble.layer.shadowOffset = CGSize(width: 0, height: 2)
        for (index, choice) in choices.enumerated() {
            let button = UIButton(type: .system)
            let image = EmojiRasterizer.image(for: choice.text, size: min(29, side * 0.75), scale: max(1, traitCollection.displayScale))
            if image == nil { failedDraws += 1 }
            button.setImage((image ?? UIImage(systemName: "square.dashed"))?.withRenderingMode(.alwaysOriginal), for: .normal)
            button.accessibilityLabel = choice.name
            button.frame = CGRect(x: 4 + CGFloat(index % columns) * side, y: 4 + CGFloat(index / columns) * side, width: side, height: side)
            button.addAction(UIAction { [weak self] _ in
                self?.dismissTones()
                self?.onInsert(choice.text)
            }, for: .touchUpInside)
            bubble.addSubview(button)
            toneButtons.append(button)
        }
        overlay.addSubview(bubble)
        overlay.accessibilityViewIsModal = true
        addSubview(overlay)
        toneOverlay = overlay
        if UIAccessibility.isVoiceOverRunning {
            UIAccessibility.post(notification: .screenChanged, argument: toneButtons.first)
        }
        return true
    }

    @objc private func dismissTones() {
        holdStart = nil
        toneOverlay?.removeFromSuperview()
        toneOverlay = nil
        toneButtons.removeAll()
    }
}

private final class EmojiCell: UICollectionViewCell {
    private let picture = UIImageView()
    private var rendered: (text: String, size: CGFloat, scale: CGFloat)?
    var activate: (() -> Void)?

    override init(frame: CGRect) {
        super.init(frame: frame)
        picture.contentMode = .center
        contentView.addSubview(picture)
        contentView.layer.cornerRadius = 7
        isAccessibilityElement = true
        accessibilityTraits = .button
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    override func layoutSubviews() {
        super.layoutSubviews()
        picture.frame = contentView.bounds
    }

    override var isHighlighted: Bool {
        didSet { contentView.backgroundColor = isHighlighted ? Palette.keyDown : .clear }
    }

    override func prepareForReuse() {
        super.prepareForReuse()
        releaseImage()
    }

    func releaseImage() {
        picture.image = nil
        rendered = nil
    }

    // Returns true if a new drawing attempt needs the placeholder.
    func show(_ emoji: Emoji, size: CGFloat, scale: CGFloat) -> Bool {
        accessibilityLabel = emoji.name
        guard rendered?.text != emoji.text || rendered?.size != size || rendered?.scale != scale else { return false }
        let image = EmojiRasterizer.image(for: emoji.text, size: size, scale: scale)
        picture.image = image ?? UIImage(systemName: "square.dashed")
        rendered = (emoji.text, size, scale)
        return image == nil
    }

    override func accessibilityActivate() -> Bool {
        activate?()
        return activate != nil
    }
}

private extension EmojiCategory {
    var titles: (ja: String, en: String) {
        switch self {
        case .frequent: ("よく使う絵文字", "Frequently Used")
        case .people: ("顔と人", "Smileys & People")
        case .nature: ("動物と自然", "Animals & Nature")
        case .food: ("食べ物と飲み物", "Food & Drink")
        case .activity: ("アクティビティ", "Activity")
        case .travel: ("旅行と場所", "Travel & Places")
        case .objects: ("物", "Objects")
        case .symbols: ("記号", "Symbols")
        case .flags: ("旗", "Flags")
        }
    }

    var symbol: String {
        switch self {
        case .frequent: "clock"
        case .people: "face.smiling"
        case .nature: "leaf"
        case .food: "fork.knife"
        case .activity: "soccerball"
        case .travel: "car.side"
        case .objects: "lightbulb"
        case .symbols: "heart"
        case .flags: "flag"
        }
    }
}

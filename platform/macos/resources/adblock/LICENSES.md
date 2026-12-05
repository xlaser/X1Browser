# 内置广告过滤规则的来源与许可证

`adblock/` 目录下的四个规则文件随应用一起分发（首次启动自动转换为 WebKit
内容拦截器规则并缓存到用户目录，之后启动直接读缓存）：

- `ublock-filters.txt` — uBlock Origin filters — https://github.com/uBlockOrigin/uAssets — GPLv3
- `easylist.txt` — EasyList — https://easylist.to/ — GPLv3
- `easyprivacy.txt` — EasyPrivacy — https://easylist.to/ — GPLv3
- `easylist-china.txt` — EasyList China — https://github.com/easylist/easylistchina — GPLv3

以上规则集均以 GPLv3 授权。X1Browser 随包分发这些规则时，需要同时提供
相应的许可证文本与规则源码（本文件与规则原文即源码）。设置里的「规则订阅」
是它们的官方地址，点「更新规则」可拉取最新版本；用户自定义规则保存在
`~/Library/Application Support/X1Browser/adblock/custom.txt`。

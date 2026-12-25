# Changelog

## [0.8.0](https://github.com/contest-keeper/ck-os/compare/v0.7.1...v0.8.0) (2026-12-25)


### Features

* give the Keeper OS desktop a default wallpaper ([#381](https://github.com/contest-keeper/ck-os/issues/381)) ([6b546db](https://github.com/contest-keeper/ck-os/commit/6b546db139887bea2f7cab5e33f5217680a806a8))
* name the computer from the name typed at first boot when the admin set no pattern ([#382](https://github.com/contest-keeper/ck-os/issues/382)) ([e04d348](https://github.com/contest-keeper/ck-os/commit/e04d348cfe8983d2f4564cb26b3f70499d7c9527))
* tell the hub when a stick runs in a virtual machine ([#386](https://github.com/contest-keeper/ck-os/issues/386)) ([0060c05](https://github.com/contest-keeper/ck-os/commit/0060c053411b285f24c6ffac0acbdabce7ba080f))
* use the wallpaper with tiny symbols and a small mark ([#383](https://github.com/contest-keeper/ck-os/issues/383)) ([71ed453](https://github.com/contest-keeper/ck-os/commit/71ed4531ff557fb3724f030b0d4d3e1709e72c73))


### Bug Fixes

* give desktop launchers their own app icons instead of the settings gear ([#379](https://github.com/contest-keeper/ck-os/issues/379)) ([3a22c47](https://github.com/contest-keeper/ck-os/commit/3a22c47e7f476cbad714ad5b911126ea44e9870f))
* stop the stick desktop flicker and boot-time failures ([#384](https://github.com/contest-keeper/ck-os/issues/384)) ([709ba41](https://github.com/contest-keeper/ck-os/commit/709ba4123d9a371ace14efd4bf02ce8e99ebe30e))
* upload many small screenshots in one pass ([#387](https://github.com/contest-keeper/ck-os/issues/387)) ([f9c642a](https://github.com/contest-keeper/ck-os/commit/f9c642aeaee0d9d44ba747bd1e755a05a7d00472))
* upload recordings after the contest when only the window is set ([#385](https://github.com/contest-keeper/ck-os/issues/385)) ([dfe32a3](https://github.com/contest-keeper/ck-os/commit/dfe32a323f7f5e4c2e16a27cd5a353b578932a81))

## [0.7.1](https://github.com/contest-keeper/ck-os/compare/v0.7.0...v0.7.1) (2026-12-20)


### Bug Fixes

* copy the image facts forge reads onto ckboot for a squashfs root ([#376](https://github.com/contest-keeper/ck-os/issues/376)) ([429b59a](https://github.com/contest-keeper/ck-os/commit/429b59af80107807e9d633923c51ae10f02dd60c))

## [0.7.0](https://github.com/contest-keeper/ck-os/compare/v0.6.0...v0.7.0) (2026-12-20)


### Features

* add compressed swap in memory on the debian image ([#369](https://github.com/contest-keeper/ck-os/issues/369)) ([42cd333](https://github.com/contest-keeper/ck-os/commit/42cd333277e4be8d81242538158b53210d88e48e))
* leave firmware no computer can load out of the debian image ([#371](https://github.com/contest-keeper/ck-os/issues/371)) ([85c4f7d](https://github.com/contest-keeper/ck-os/commit/85c4f7d00a81f83cd6496b181ffcaa9348e52508))
* log sec-fetch headers in the proxy log and the network report ([#354](https://github.com/contest-keeper/ck-os/issues/354)) ([d1caa82](https://github.com/contest-keeper/ck-os/commit/d1caa8225010ab8f893549d3108f191126e2da0e))
* put the contest first in the chromium bookmarks ([#360](https://github.com/contest-keeper/ck-os/issues/360)) ([8e169c4](https://github.com/contest-keeper/ck-os/commit/8e169c4b1a9f80a0544e36b1af6b537bc64663f3))
* replace the xfce session with fluxbox on the debian image ([#373](https://github.com/contest-keeper/ck-os/issues/373)) ([9485809](https://github.com/contest-keeper/ck-os/commit/94858097d1713009b4944c30741cd0e562783803))
* report the laptop battery in the heartbeat ([#356](https://github.com/contest-keeper/ck-os/issues/356)) ([f5d0b8a](https://github.com/contest-keeper/ck-os/commit/f5d0b8a8e091515343e4b7fd287d4b4211d42832))
* show chromium bookmarks directly on the bookmarks bar ([#364](https://github.com/contest-keeper/ck-os/issues/364)) ([d1ecef9](https://github.com/contest-keeper/ck-os/commit/d1ecef95d8be6b6b2db4b0b6d25da6ac92601851))
* show the laptop battery level in the desktop panel ([#361](https://github.com/contest-keeper/ck-os/issues/361)) ([f03527a](https://github.com/contest-keeper/ck-os/commit/f03527a512255cee85e09901d67f784ecf0ef585))
* show the privacy and welcome notices in the gtk 3 messages window ([#368](https://github.com/contest-keeper/ck-os/issues/368)) ([676e9bf](https://github.com/contest-keeper/ck-os/commit/676e9bf5a0f1173fd9e1e5ce7853435f7124b0e2))
* store the read-only root compressed as squashfs ([#370](https://github.com/contest-keeper/ck-os/issues/370)) ([5e8b0f5](https://github.com/contest-keeper/ck-os/commit/5e8b0f5b45c2e0937f8a14508e631a4db226b3a1))
* upload active evidence log snapshots during the contest ([#353](https://github.com/contest-keeper/ck-os/issues/353)) ([4a46f18](https://github.com/contest-keeper/ck-os/commit/4a46f1854712c31bb6fdfe3f000a9a4b61c40a01))


### Bug Fixes

* boot the stick through Debian's signed files on Secure Boot laptops ([#350](https://github.com/contest-keeper/ck-os/issues/350)) ([8d2455e](https://github.com/contest-keeper/ck-os/commit/8d2455eb26816a48bca7b2edfc97279ff80c3bd3))
* clearer messages and prompts on the stick ([#343](https://github.com/contest-keeper/ck-os/issues/343)) ([55fe3a9](https://github.com/contest-keeper/ck-os/commit/55fe3a97bb02626305b7ee88c91ef5ae53210693))
* copy, paste and split screen on the stick's desktop ([#349](https://github.com/contest-keeper/ck-os/issues/349)) ([a085ef5](https://github.com/contest-keeper/ck-os/commit/a085ef5954b3622b9e9556a9abcdec2f2aa4f706))
* count a host-bus hotkey input without typing keys as built in ([#362](https://github.com/contest-keeper/ck-os/issues/362)) ([19d8739](https://github.com/contest-keeper/ck-os/commit/19d8739171f5d9383751877ecc632577e25c055a))
* give the toram boot test guest 12 GiB ([#345](https://github.com/contest-keeper/ck-os/issues/345)) ([36aca5d](https://github.com/contest-keeper/ck-os/commit/36aca5d314dd228a5708944c8e2da2d7614a5823))
* keep the laptop fingerprint across a reboot or power loss ([#355](https://github.com/contest-keeper/ck-os/issues/355)) ([9cbd126](https://github.com/contest-keeper/ck-os/commit/9cbd12617c4b3912dc3b77e4ab35d1cca26a258c))
* keep the stick from writing the host hardware clock ([#365](https://github.com/contest-keeper/ck-os/issues/365)) ([41c6386](https://github.com/contest-keeper/ck-os/commit/41c638606aa56c69257e96b3c1d9d902cab957c7))
* make contest notices expire and replace instead of stacking ([#363](https://github.com/contest-keeper/ck-os/issues/363)) ([541d417](https://github.com/contest-keeper/ck-os/commit/541d417d9492437b0119be8d9465b9a840152fb8))
* mark the boot stick and built-in parts in the device report ([#358](https://github.com/contest-keeper/ck-os/issues/358)) ([bdd7fdd](https://github.com/contest-keeper/ck-os/commit/bdd7fdd7e2e6b2abfe1641dbadf55a93971e94de))
* scroll touchpads like windows, content follows the fingers ([#357](https://github.com/contest-keeper/ck-os/issues/357)) ([1552e4f](https://github.com/contest-keeper/ck-os/commit/1552e4fa4d022db36c37c293da182a8f8da3ae67))
* stick test fixes and bookmarks ([#347](https://github.com/contest-keeper/ck-os/issues/347)) ([b4ab574](https://github.com/contest-keeper/ck-os/commit/b4ab574a0a50ff7cccd44f1963d2f4a6c538ddbc))
* take the alert picture from the moment of the request ([#359](https://github.com/contest-keeper/ck-os/issues/359)) ([8adc3da](https://github.com/contest-keeper/ck-os/commit/8adc3daf7e6ed6794a2295b22f5a248f4537b055))
* tell the contestant when the offline documentation could not be prepared ([#351](https://github.com/contest-keeper/ck-os/issues/351)) ([a5751fd](https://github.com/contest-keeper/ck-os/commit/a5751fddd80b7d2754b18593711a533930952d2c))

## [0.6.0](https://github.com/contest-keeper/ck-os/compare/v0.5.0...v0.6.0) (2026-12-14)


### Features

* accept offline docs bookmarks by updating ck-protocol ([#339](https://github.com/contest-keeper/ck-os/issues/339)) ([3a730d3](https://github.com/contest-keeper/ck-os/commit/3a730d3b152a9a9dc430d2abd0d6a14efa7830e8))

## [0.5.0](https://github.com/contest-keeper/ck-os/compare/v0.4.0...v0.5.0) (2026-12-13)


### Features

* add contestant guides to the curated documentation ([#336](https://github.com/contest-keeper/ck-os/issues/336)) ([33f6949](https://github.com/contest-keeper/ck-os/commit/33f6949527e45e809603d68c3c794e5566d7d887))


### Bug Fixes

* give the protected image root partition 7 GiB ([#337](https://github.com/contest-keeper/ck-os/issues/337)) ([25af87d](https://github.com/contest-keeper/ck-os/commit/25af87dae05cbdcf24cfa25f17706d487f1741d9))
* use normal scrolling for mice and touchpads ([#334](https://github.com/contest-keeper/ck-os/issues/334)) ([301dea4](https://github.com/contest-keeper/ck-os/commit/301dea48d7dcea898895d915c8ff227ee6677c3e))

## [0.4.0](https://github.com/contest-keeper/ck-os/compare/v0.3.1...v0.4.0) (2026-12-11)


### Features

* add an admin settings app on the stick ([#268](https://github.com/contest-keeper/ck-os/issues/268)) ([7aa02bd](https://github.com/contest-keeper/ck-os/commit/7aa02bd0bc62c75cddd19904cb73d72a4355c67c))
* add devices.policy self-test row and device evidence item ([#313](https://github.com/contest-keeper/ck-os/issues/313)) ([90645a8](https://github.com/contest-keeper/ck-os/commit/90645a8b8972f140b4ef118047ab7e48ad5e56fc))
* add the self-test checks to the agent ([#276](https://github.com/contest-keeper/ck-os/issues/276)) ([946d8b3](https://github.com/contest-keeper/ck-os/commit/946d8b37fa8d4308778d089f99a3b3ab83c881f9))
* apply network fallback safeguards ([#296](https://github.com/contest-keeper/ck-os/issues/296)) ([318fabe](https://github.com/contest-keeper/ck-os/commit/318fabe79c5714c9d2c59f305c79d24a8120ef15))
* cap the contestant's disk use with a user quota ([#271](https://github.com/contest-keeper/ck-os/issues/271)) ([b86b0ca](https://github.com/contest-keeper/ck-os/commit/b86b0cac6af7d92a4b0ac4bddbe3a313463fb50d))
* cap the size of the sent copies by the machine's RAM ([#312](https://github.com/contest-keeper/ck-os/issues/312)) ([fc968c7](https://github.com/contest-keeper/ck-os/commit/fc968c7874b2b3c3c1bcaf1f14339d76b1383cb3))
* copy the protected root into memory at boot ([#263](https://github.com/contest-keeper/ck-os/issues/263)) ([05475f8](https://github.com/contest-keeper/ck-os/commit/05475f88a99764c4ae4cf75b9ca4cd7ebdbe0fe1))
* encrypt agent recordings and pictures ([#294](https://github.com/contest-keeper/ck-os/issues/294)) ([ab0e772](https://github.com/contest-keeper/ck-os/commit/ab0e77206e5fb8d554bff69beaa7897e22154215))
* lock the screen for an approved pause and report it ([#324](https://github.com/contest-keeper/ck-os/issues/324)) ([9f07484](https://github.com/contest-keeper/ck-os/commit/9f07484673b21ad35c285c972f11e037131e2cc4))
* monitor bluetooth and report connectivity to the hub ([#267](https://github.com/contest-keeper/ck-os/issues/267)) ([6ded96f](https://github.com/contest-keeper/ck-os/commit/6ded96f5c535c015072f13844a11f56caf7db6a8))
* monitor network fallback conditions ([#282](https://github.com/contest-keeper/ck-os/issues/282)) ([1c2db48](https://github.com/contest-keeper/ck-os/commit/1c2db48cf5b5a252e4e6016abd7768dab5a50b90))
* mount signed offline documentation ([#300](https://github.com/contest-keeper/ck-os/issues/300)) ([7b1d90c](https://github.com/contest-keeper/ck-os/commit/7b1d90ce115fc219a9905f4de3302fbf83a3c7fc))
* package curated offline reference books ([#298](https://github.com/contest-keeper/ck-os/issues/298)) ([3dffb1e](https://github.com/contest-keeper/ck-os/commit/3dffb1eff6879c1129661debabdfe310f82f11c8))
* read contest programs into memory before the login screen ([#262](https://github.com/contest-keeper/ck-os/issues/262)) ([0a4316a](https://github.com/contest-keeper/ck-os/commit/0a4316a193af21ad702249a8e75dbda0222890e7))
* replace Firefox with Chromium on the debian image ([#308](https://github.com/contest-keeper/ck-os/issues/308)) ([82a46d6](https://github.com/contest-keeper/ck-os/commit/82a46d612538e982f7ada33fdcf750f99cf2b752))
* report a Boot event first in every boot ([#279](https://github.com/contest-keeper/ck-os/issues/279)) ([c42b6ea](https://github.com/contest-keeper/ck-os/commit/c42b6ea83a5b495e50ae2fc8c77153408acb55f2))
* report the device inventory to the Hub ([#304](https://github.com/contest-keeper/ck-os/issues/304)) ([34945df](https://github.com/contest-keeper/ck-os/commit/34945dfe7d100b493bc9f08a1ec4cf056943283a))
* resend queued reports on hub request ([#280](https://github.com/contest-keeper/ck-os/issues/280)) ([d3f530b](https://github.com/contest-keeper/ck-os/commit/d3f530b4ed8b01ed2efeab8c5c231a221203f3d8))
* rotate stick credentials at boot ([#290](https://github.com/contest-keeper/ck-os/issues/290)) ([431d208](https://github.com/contest-keeper/ck-os/commit/431d2087650c5852830982618568ea1f28fa8e5a))
* run and report scheduled stick self-tests ([#281](https://github.com/contest-keeper/ck-os/issues/281)) ([9d183eb](https://github.com/contest-keeper/ck-os/commit/9d183eb01168513baa98ed451a8bc0e1030056f6))
* show the contest countdown on the stick ([#283](https://github.com/contest-keeper/ck-os/issues/283)) ([750afd9](https://github.com/contest-keeper/ck-os/commit/750afd93895291953b3e76f56b33698170de7bf3))
* show the notice and How-to in the organiser's chosen language first ([#310](https://github.com/contest-keeper/ck-os/issues/310)) ([ac63105](https://github.com/contest-keeper/ck-os/commit/ac6310523bc806877644051f3387f7b767c3393a))
* show the privacy notice and how to in one language with a switch button ([#303](https://github.com/contest-keeper/ck-os/issues/303)) ([e38aea1](https://github.com/contest-keeper/ck-os/commit/e38aea1a2c4618d96704fa218bfcd110de481eb5))
* show the privacy notice on the stick ([#284](https://github.com/contest-keeper/ck-os/issues/284)) ([034fbe6](https://github.com/contest-keeper/ck-os/commit/034fbe6896ed80cd9600df572f3932e871bf371c))
* sign heartbeats, events and upload starts with their version 2 tag ([#297](https://github.com/contest-keeper/ck-os/issues/297)) ([d603175](https://github.com/contest-keeper/ck-os/commit/d603175a52c04e261c585c578210ad86763fc19f))
* write an encrypted evidence log on the stick ([#301](https://github.com/contest-keeper/ck-os/issues/301)) ([d256f89](https://github.com/contest-keeper/ck-os/commit/d256f89c2b80990d632e8b270db81762991c4ec1))


### Bug Fixes

* bound resend gaps and keep the queue report ([#285](https://github.com/contest-keeper/ck-os/issues/285)) ([cab6e3b](https://github.com/contest-keeper/ck-os/commit/cab6e3be2db89259c937d34a34c6ca59a96b5c9e))
* ck-os lows batch and staging-clear safety note ([#323](https://github.com/contest-keeper/ck-os/issues/323)) ([c764a36](https://github.com/contest-keeper/ck-os/commit/c764a36e4ca34bf91072a31d21df97dcf32d11ae))
* ck-os lows batch two ([#325](https://github.com/contest-keeper/ck-os/issues/325)) ([a6cd27f](https://github.com/contest-keeper/ck-os/commit/a6cd27f5166b084cddc02d6adecbf070865977bc))
* clear stale offline docs cache when docs are removed or config is unsigned ([#320](https://github.com/contest-keeper/ck-os/issues/320)) ([589d2c3](https://github.com/contest-keeper/ck-os/commit/589d2c3f923fa2b336e84067ffe0138927d60635))
* clear stale staging files and archive under the queue lock ([#319](https://github.com/contest-keeper/ck-os/issues/319)) ([a77b874](https://github.com/contest-keeper/ck-os/commit/a77b874f732b761dca35da2fd7ca28299c132ff2))
* confirm a fallback outage when the judge probe times out ([#291](https://github.com/contest-keeper/ck-os/issues/291)) ([40d3e6f](https://github.com/contest-keeper/ck-os/commit/40d3e6f9e8bd78f86a21fcdbf2dcaa509bee19f3))
* copy the root into memory when the initramfs has no basename ([#269](https://github.com/contest-keeper/ck-os/issues/269)) ([7403fbd](https://github.com/contest-keeper/ck-os/commit/7403fbdf55a601d735ddef1dd983ceb8772704a8))
* correct the countdown notices and clock handling ([#289](https://github.com/contest-keeper/ck-os/issues/289)) ([0c4fcd7](https://github.com/contest-keeper/ck-os/commit/0c4fcd7cedc0e5a2c7259c00db88b9cee097747b))
* cut encrypted recording segments to 60 s so a kill loses less ([#322](https://github.com/contest-keeper/ck-os/issues/322)) ([4472de8](https://github.com/contest-keeper/ck-os/commit/4472de887f4c1302a4e60f05d67b4c62c60c5df3))
* keep recordings the hub has not confirmed ([#275](https://github.com/contest-keeper/ck-os/issues/275)) ([c8d1992](https://github.com/contest-keeper/ck-os/commit/c8d199292aecd0e02769fb0366f8f879a7d61e85))
* keep squid logs in RAM on the stick ([#309](https://github.com/contest-keeper/ck-os/issues/309)) ([5882769](https://github.com/contest-keeper/ck-os/commit/58827696bdf0e09d2ac20683a3c062974a0ff39f))
* keep the built-in privacy notice when the organiser adds one ([#288](https://github.com/contest-keeper/ck-os/issues/288)) ([7e3ae80](https://github.com/contest-keeper/ck-os/commit/7e3ae80a95112b69cf9f7647596c6f8e1db528f8))
* keep the self-test out of the contest window ([#286](https://github.com/contest-keeper/ck-os/issues/286)) ([c90ed7b](https://github.com/contest-keeper/ck-os/commit/c90ed7b89bee21c76f4de789609f35f390d137f8))
* key the device serial and MAC hashes with a per-stick secret ([#318](https://github.com/contest-keeper/ck-os/issues/318)) ([9876119](https://github.com/contest-keeper/ck-os/commit/9876119683b3d2fd9404fa93ffc668b02ae9b306))
* let a cabled venue open the fallback with Wi-Fi off ([#287](https://github.com/contest-keeper/ck-os/issues/287)) ([346b188](https://github.com/contest-keeper/ck-os/commit/346b188c443ae49080996e0e8bbbf17525153f3e))
* make set_identity_required writable and harden reset, screenshots, and icewm ([#258](https://github.com/contest-keeper/ck-os/issues/258)) ([32b9194](https://github.com/contest-keeper/ck-os/commit/32b91949586a2ecfe0ab87aa70d53dce5868636d))
* make the Chromium checks of the smoke suite run on the debian image ([#327](https://github.com/contest-keeper/ck-os/issues/327)) ([3242d62](https://github.com/contest-keeper/ck-os/commit/3242d62175bf969064ef66d216f99f24946d4c0f))
* move the fallback close off the main loop and stop reset blocking config ([#317](https://github.com/contest-keeper/ck-os/issues/317)) ([a7707ea](https://github.com/contest-keeper/ck-os/commit/a7707ea8fdcde2c7d118105246e89b40bd8da677))
* pin the proxy log to no headers or query strings and cap the journal ([#306](https://github.com/contest-keeper/ck-os/issues/306)) ([310b39d](https://github.com/contest-keeper/ck-os/commit/310b39d7e8ee961d1d15676b51076d1f7eff37d2))
* probe old boots without holding the queue lock ([#315](https://github.com/contest-keeper/ck-os/issues/315)) ([c488100](https://github.com/contest-keeper/ck-os/commit/c4881001e19609dbfee20d4b559f39e54564c080))
* publish the boot-key certificate of a signed image ([#278](https://github.com/contest-keeper/ck-os/issues/278)) ([2a1a773](https://github.com/contest-keeper/ck-os/commit/2a1a773e03274aa74f259fff3a51a45c67af1ccd))
* refuse to record or send pictures in the clear when no data recipient is set ([#321](https://github.com/contest-keeper/ck-os/issues/321)) ([bcf535d](https://github.com/contest-keeper/ck-os/commit/bcf535d2c50a77feb081f1634d9c1ae8d5d018ec))
* report a switched-off radio as not blocked when no block is configured ([#305](https://github.com/contest-keeper/ck-os/issues/305)) ([0cc1556](https://github.com/contest-keeper/ck-os/commit/0cc155631d2194efc4dc6ef40f447225fc380d0c))
* restrict wifi polkit rule to own connections and block usb network tethering ([#260](https://github.com/contest-keeper/ck-os/issues/260)) ([22f9864](https://github.com/contest-keeper/ck-os/commit/22f9864c39439342f5feb21cc61086c50e55f715))
* select the CKCONFIG layout from a tested constant ([#316](https://github.com/contest-keeper/ck-os/issues/316)) ([e3e7bba](https://github.com/contest-keeper/ck-os/commit/e3e7bba57996892ec192bdd671616021462a0dce))
* team reset wipes recordings, events and proxy logs ([#307](https://github.com/contest-keeper/ck-os/issues/307)) ([f67dcaf](https://github.com/contest-keeper/ck-os/commit/f67dcafee71c1869049006c9115dfab687e5f2f6))
* use delivered events, both clocks and parallel probes in the fallback ([#292](https://github.com/contest-keeper/ck-os/issues/292)) ([cd39a1b](https://github.com/contest-keeper/ck-os/commit/cd39a1b0ca981e9c1b2c284ee86e955e217218d2))

## [0.3.1](https://github.com/contest-keeper/ck-os/compare/v0.3.0...v0.3.1) (2026-12-06)


### Bug Fixes

* keep boot usb storage authorized on read-only and verity roots ([#257](https://github.com/contest-keeper/ck-os/issues/257)) ([1d2aa69](https://github.com/contest-keeper/ck-os/commit/1d2aa691f4f6aa8c6077ac8142f8ebcf2199611a))
* normalize http paths in ck-capture and tighten squid icap bypass ([#254](https://github.com/contest-keeper/ck-os/issues/254)) ([1f92ce2](https://github.com/contest-keeper/ck-os/commit/1f92ce23df3c726704475ff8deacd14b1ec26de3))
* request full form body after icap preview truncation ([#256](https://github.com/contest-keeper/ck-os/issues/256)) ([e2c3ce3](https://github.com/contest-keeper/ck-os/commit/e2c3ce3cde9a3cae7fdc6336d5ed95e352df44e1))

## [0.3.0](https://github.com/contest-keeper/ck-os/compare/v0.2.4...v0.3.0) (2026-12-06)


### Features

* add an experimental light debian image with icewm for c++ and python ([#231](https://github.com/contest-keeper/ck-os/issues/231)) ([69f6499](https://github.com/contest-keeper/ck-os/commit/69f64991e005b420e47d729cc5a75d2b0c78bf74))
* alert when a contestant opens a vjudge page outside the contest ([#221](https://github.com/contest-keeper/ck-os/issues/221)) ([befe079](https://github.com/contest-keeper/ck-os/commit/befe079a3291120fcc16b57424a25b2040f1bcd7))
* ask for the name or team name before the desktop ([#215](https://github.com/contest-keeper/ck-os/issues/215)) ([b8fe405](https://github.com/contest-keeper/ck-os/commit/b8fe4054143f3cb20b006fe44fb34a35138239ea))
* let the image patch install the hub's public keys ([#245](https://github.com/contest-keeper/ck-os/issues/245)) ([25c8d0c](https://github.com/contest-keeper/ck-os/commit/25c8d0c622e54d56d568ce7412f84368a86f4f3d))
* read firefox and vscodium ahead after login so they start faster from a stick ([#230](https://github.com/contest-keeper/ck-os/issues/230)) ([3583d20](https://github.com/contest-keeper/ck-os/commit/3583d209d407bc9ec33c97fc33e5e32ed24d085c))
* replace the whole allowlist on a live stick and report what the proxy allows ([#222](https://github.com/contest-keeper/ck-os/issues/222)) ([6ed7c29](https://github.com/contest-keeper/ck-os/commit/6ed7c291156ce6913d4292400eee3fa0df239c9f))
* send a network alert with a screenshot when the proxy refuses a request ([#216](https://github.com/contest-keeper/ck-os/issues/216)) ([e9567ed](https://github.com/contest-keeper/ck-os/commit/e9567edb3203e0b437a4fe940d572fe5258ff655))
* write the wifi security type and hidden flag into the networkmanager profile ([#227](https://github.com/contest-keeper/ck-os/issues/227)) ([001f5d1](https://github.com/contest-keeper/ck-os/commit/001f5d1c971d8141a0787820cbd161bc02ee7ab1))


### Bug Fixes

* bind codeforces submit capture to the session cookie ([#239](https://github.com/contest-keeper/ck-os/issues/239)) ([51e15b6](https://github.com/contest-keeper/ck-os/commit/51e15b6a4b2d2924f237fb9484e41467e787783e))
* do not hold the desktop for a minute on a stick with no hub ([#224](https://github.com/contest-keeper/ck-os/issues/224)) ([7cf0de3](https://github.com/contest-keeper/ck-os/commit/7cf0de33378a0378f269f7c5177ea0e635df7dfc))
* install a notification service on debian so pop-ups are shown ([#235](https://github.com/contest-keeper/ck-os/issues/235)) ([b38d0bb](https://github.com/contest-keeper/ck-os/commit/b38d0bb16f79d64f36623d2c4df1dba5a2908437))
* install the svg loader and rebuild the icon cache so messages has an icon ([#220](https://github.com/contest-keeper/ck-os/issues/220)) ([614a2ce](https://github.com/contest-keeper/ck-os/commit/614a2ceb72ab82e175d1fd2e43f83d8c9263b2f5))
* install wpasupplicant, wireless-regdb and polkitd in every image ([#219](https://github.com/contest-keeper/ck-os/issues/219)) ([1825e9f](https://github.com/contest-keeper/ck-os/commit/1825e9fde29fb6afcfa2b664bad562329d221f84))
* install x11-utils on debian so the screen is recorded ([#226](https://github.com/contest-keeper/ck-os/issues/226)) ([07defbb](https://github.com/contest-keeper/ck-os/commit/07defbbe6ea5f4252a8e6519a2966da9554b300c))
* keep alerts and recordings from being silenced ([#243](https://github.com/contest-keeper/ck-os/issues/243)) ([26af798](https://github.com/contest-keeper/ck-os/commit/26af798542bf54e8952a35b706ec032bf1c63fea))
* lock encrypted dns and the add-on page in firefox ([#248](https://github.com/contest-keeper/ck-os/issues/248)) ([521356f](https://github.com/contest-keeper/ck-os/commit/521356f6863dd91fbd6656746720b706229da9cf))
* refuse bare addresses and non-web ports in squid ([#241](https://github.com/contest-keeper/ck-os/issues/241)) ([006a921](https://github.com/contest-keeper/ck-os/commit/006a921c7975e07bf97b2b61ad62ef453e477324))
* remove the vjudge runs at a team reset under the writer's lock ([#229](https://github.com/contest-keeper/ck-os/issues/229)) ([c6236f0](https://github.com/contest-keeper/ck-os/commit/c6236f095a9f04334e9d6a5681ae710ed13c89e1))
* report a missing settings file and keep the last verified settings ([#252](https://github.com/contest-keeper/ck-os/issues/252)) ([0bcc8f0](https://github.com/contest-keeper/ck-os/commit/0bcc8f0b524bb0d738f20902c3d594c98c203828))
* report vjudge practice submits to the hub as contest 0 ([#225](https://github.com/contest-keeper/ck-os/issues/225)) ([a8ced68](https://github.com/contest-keeper/ck-os/commit/a8ced6877efdfb3ead40b0567b5bb853a732a23a))
* restart squid when dns appears and write the wifi file before networkmanager starts ([#218](https://github.com/contest-keeper/ck-os/issues/218)) ([200d03d](https://github.com/contest-keeper/ck-os/commit/200d03de293b52782b8b469b450d573f7912c16d))
* sandbox ck-capture like the other keeper units ([#242](https://github.com/contest-keeper/ck-os/issues/242)) ([f53f5f1](https://github.com/contest-keeper/ck-os/commit/f53f5f1819d5b44bf8c71d710277a485c2976814))
* say that the light image is experimental in its listed name ([#238](https://github.com/contest-keeper/ck-os/issues/238)) ([daabc25](https://github.com/contest-keeper/ck-os/commit/daabc2546086e49057c0e6c58a3b893b66fade57))
* scope the identity token to the image job and close two small gaps ([#244](https://github.com/contest-keeper/ck-os/issues/244)) ([d5dffd1](https://github.com/contest-keeper/ck-os/commit/d5dffd174897cba2a1555e72c379e76c73341769))
* ship wifi firmware and harden the network lock ([#214](https://github.com/contest-keeper/ck-os/issues/214)) ([3a9aefb](https://github.com/contest-keeper/ck-os/commit/3a9aefb8c8ac01952ac2bf8e7faa90a4fa7bf98c))

## [0.2.4](https://github.com/contest-keeper/ck-os/compare/v0.2.3...v0.2.4) (2026-12-04)


### Bug Fixes

* keep the agent stopped through a team reset and start it after the new account ([#206](https://github.com/contest-keeper/ck-os/issues/206)) ([9905d7e](https://github.com/contest-keeper/ck-os/commit/9905d7ed3de433b0a89e5a113c8c3bd0580246d8))

## [0.2.3](https://github.com/contest-keeper/ck-os/compare/v0.2.2...v0.2.3) (2026-12-04)


### Bug Fixes

* give code::blocks projects of the same name their own build paths ([#208](https://github.com/contest-keeper/ck-os/issues/208)) ([7dbbcc5](https://github.com/contest-keeper/ck-os/commit/7dbbcc5faa55809a7a3cea234fbc1f089f330c20))

## [0.2.2](https://github.com/contest-keeper/ck-os/compare/v0.2.1...v0.2.2) (2026-12-04)


### Bug Fixes

* build the unix-only config tests only on unix ([#205](https://github.com/contest-keeper/ck-os/issues/205)) ([782d9b9](https://github.com/contest-keeper/ck-os/commit/782d9b97335efbf80ea243019df94e2473b76be2))
* honour a recorder stop during the start delay ([#207](https://github.com/contest-keeper/ck-os/issues/207)) ([b842173](https://github.com/contest-keeper/ck-os/commit/b8421733fe164fa61e55631a116f7e3c8f782288))
* start nothing when another file became active while saving ([#209](https://github.com/contest-keeper/ck-os/issues/209)) ([9785720](https://github.com/contest-keeper/ck-os/commit/978572004aebd0eab1a4fdf4b7df8608fa81954e))

## [0.2.1](https://github.com/contest-keeper/ck-os/compare/v0.2.0...v0.2.1) (2026-12-04)


### Bug Fixes

* keep a screenshot allowance for a command that takes a picture ([#204](https://github.com/contest-keeper/ck-os/issues/204)) ([956a3fa](https://github.com/contest-keeper/ck-os/commit/956a3fa2a1ca258400c5eed620cd418c89573ecc))
* never name a late vjudge sign-in answer after the next form ([#203](https://github.com/contest-keeper/ck-os/issues/203)) ([0f096b0](https://github.com/contest-keeper/ck-os/commit/0f096b0f92dc27183f44eee6d2351493f9f58431))
* star out a path segment that carries a token next to its marker ([#202](https://github.com/contest-keeper/ck-os/issues/202)) ([6062d92](https://github.com/contest-keeper/ck-os/commit/6062d92a08131f3b03cbe76bc4174b9d7e40f723))

## [0.2.0](https://github.com/contest-keeper/ck-os/compare/v0.1.3...v0.2.0) (2026-12-04)


### Features

* add run and debug buttons to VSCodium ([#186](https://github.com/contest-keeper/ck-os/issues/186)) ([665ac84](https://github.com/contest-keeper/ck-os/commit/665ac8480312eee7308fdfbfbe2f718bfc94ff16))
* ask for names at first boot, notify for messages, restyle the stick ([#184](https://github.com/contest-keeper/ck-os/issues/184)) ([4a4c9fb](https://github.com/contest-keeper/ck-os/commit/4a4c9fb28aa8f8bd4f5a589945dd7d2e49f1a56b))
* ask for the team name on first start ([#182](https://github.com/contest-keeper/ck-os/issues/182)) ([60b2678](https://github.com/contest-keeper/ck-os/commit/60b2678c8af1dfe8e2457d29f974be0149b1929f))
* let contestants message the organisers ([#181](https://github.com/contest-keeper/ck-os/issues/181)) ([b6bfcf2](https://github.com/contest-keeper/ck-os/commit/b6bfcf268975ebcf545d8271b66c14ec634b4fe6))
* place the admin's files on the contestant's desktop and documents ([#187](https://github.com/contest-keeper/ck-os/issues/187)) ([58d0d3e](https://github.com/contest-keeper/ck-os/commit/58d0d3e2285cc84c80a11c08c065202c9a436d96))
* remove geany from the stick ([#177](https://github.com/contest-keeper/ck-os/issues/177)) ([244d89f](https://github.com/contest-keeper/ck-os/commit/244d89fa4683269328f4b1751770edd2f82ae7c2))
* rename the organizer account to admin and keep the contestant password-free ([#178](https://github.com/contest-keeper/ck-os/issues/178)) ([c52e318](https://github.com/contest-keeper/ck-os/commit/c52e3180c110d0a6334ef23daa2725634fd45357))
* run files from VSCodium and install gdb for Code::Blocks ([#176](https://github.com/contest-keeper/ck-os/issues/176)) ([4e41d67](https://github.com/contest-keeper/ck-os/commit/4e41d670439ed6ad465ea1ac7b54d3b53fc38d50))
* show a privacy notice on the stick before recording ([#191](https://github.com/contest-keeper/ck-os/issues/191)) ([2841311](https://github.com/contest-keeper/ck-os/commit/2841311885e2d03ca2a744b524df5cc090327269))
* start and stop the recorder on hub command ([#185](https://github.com/contest-keeper/ck-os/issues/185)) ([2c5714f](https://github.com/contest-keeper/ck-os/commit/2c5714f2c046e2c4a16f8036e3a6c0d456a7b5af))
* take a screenshot when the hub asks for one ([#180](https://github.com/contest-keeper/ck-os/issues/180)) ([88af1df](https://github.com/contest-keeper/ck-os/commit/88af1df8009cc0b8ef680a5806cd1695c69f777b))
* take the organiser's allowed sites from the hub ([#188](https://github.com/contest-keeper/ck-os/issues/188)) ([e2d0fe3](https://github.com/contest-keeper/ck-os/commit/e2d0fe3c55b8acab680876db7c12e97b9ad5d5c1))
* tell the contestant the screen is recorded ([#168](https://github.com/contest-keeper/ck-os/issues/168)) ([df457dd](https://github.com/contest-keeper/ck-os/commit/df457ddd7bbb4c18a08596a2be139e9cc33db1fc))
* tell the person at the machine when reports are not getting through ([#171](https://github.com/contest-keeper/ck-os/issues/171)) ([668ce09](https://github.com/contest-keeper/ck-os/commit/668ce094baa454d356f01d84aa3531f49b6d2c79))


### Bug Fixes

* bump ck-protocol to 0.8.0 ([#200](https://github.com/contest-keeper/ck-os/issues/200)) ([26cf882](https://github.com/contest-keeper/ck-os/commit/26cf882ba1e48e37c4794fbc2c3db1eb3a1e163c))
* go on uploading recordings after one the hub refuses ([#194](https://github.com/contest-keeper/ck-os/issues/194)) ([2766835](https://github.com/contest-keeper/ck-os/commit/27668351c1c0c8f131e50b02f8723f1d83856cc1))
* install the webp picture loader so a webp wallpaper shows ([#174](https://github.com/contest-keeper/ck-os/issues/174)) ([5b6ff2b](https://github.com/contest-keeper/ck-os/commit/5b6ff2b8dbe631dcff1613c02c9d4fb466d3f5f2))
* keep room in a full queue for logins and submissions ([#170](https://github.com/contest-keeper/ck-os/issues/170)) ([fb8f330](https://github.com/contest-keeper/ck-os/commit/fb8f33034a55b184e7900d9123940b9a7dc1135a))
* refuse the develop settings key and an unpublished release image ([#192](https://github.com/contest-keeper/ck-os/issues/192)) ([2b91365](https://github.com/contest-keeper/ck-os/commit/2b91365db8fd630944a709c95183ebe38d38205e))
* report a vjudge sign-in before the first submission ([#179](https://github.com/contest-keeper/ck-os/issues/179)) ([2a0da80](https://github.com/contest-keeper/ck-os/commit/2a0da808bed26fbb60e98daffea32df715023fdc))
* resolve the new shellcheck warnings about cp -r and grep -q in a pipe ([#175](https://github.com/contest-keeper/ck-os/issues/175)) ([db512ab](https://github.com/contest-keeper/ck-os/commit/db512abf2d490249d963db9d12c47b4a9443b912))
* send a backlog within the hub's limit and back off while nothing gets through ([#169](https://github.com/contest-keeper/ck-os/issues/169)) ([0d4c338](https://github.com/contest-keeper/ck-os/commit/0d4c3383fccce6712064791899e5c91c6dc9f4f7))
* ship the agent's third-party licences with every published image ([#199](https://github.com/contest-keeper/ck-os/issues/199)) ([5df14b5](https://github.com/contest-keeper/ck-os/commit/5df14b575bea4c057090eea833bf11dbb4649bfb))
* show a recorder whose encoder keeps failing as not recording ([#193](https://github.com/contest-keeper/ck-os/issues/193)) ([a453f87](https://github.com/contest-keeper/ck-os/commit/a453f877d07d526e6f5117fbd41c3f3da957bdb0))
* star out possible tokens in the page addresses sent to the hub ([#195](https://github.com/contest-keeper/ck-os/issues/195)) ([e2957ff](https://github.com/contest-keeper/ck-os/commit/e2957ffca8f4f34d63172e7811c67e83751eb7c6))

## [0.1.3](https://github.com/contest-keeper/ck-os/compare/v0.1.2...v0.1.3) (2026-12-02)


### Bug Fixes

* update the yanked pin-project-lite ([#164](https://github.com/contest-keeper/ck-os/issues/164)) ([29b8dc5](https://github.com/contest-keeper/ck-os/commit/29b8dc5d2dacf7d175b4e3ab000776895d87c627))

## [0.1.2](https://github.com/contest-keeper/ck-os/compare/v0.1.1...v0.1.2) (2026-12-02)


### Bug Fixes

* make user facing messages clearer and more formal ([#161](https://github.com/contest-keeper/ck-os/issues/161)) ([0fb4d82](https://github.com/contest-keeper/ck-os/commit/0fb4d8290deba9c3b35eb2d9d720a48a47a68dd5))

## [0.1.1](https://github.com/contest-keeper/ck-os/compare/v0.1.0...v0.1.1) (2026-12-02)


### Bug Fixes

* resolve SonarCloud findings ([#159](https://github.com/contest-keeper/ck-os/issues/159)) ([37b2f78](https://github.com/contest-keeper/ck-os/commit/37b2f787198b730284ea37f68ab521fa6d416b1f))

## 0.1.0 (2026-11-30)


### Features

* add ck-vmtest and the agent self-test report ([#12](https://github.com/contest-keeper/ck-os/issues/12)) ([d7454fe](https://github.com/contest-keeper/ck-os/commit/d7454fe1b71cfed633029e6d3be91ff627c88e82))
* add network lock to the stick image ([#28](https://github.com/contest-keeper/ck-os/issues/28)) ([4a15c30](https://github.com/contest-keeper/ck-os/commit/4a15c30b90c777d4fc4820253fc13e675cbab910))
* add Squid with a per-stick CA to the image and make capture fail closed ([#51](https://github.com/contest-keeper/ck-os/issues/51)) ([c61309a](https://github.com/contest-keeper/ck-os/commit/c61309aa30c5138f9ccfca55d74baf254c03cc20))
* add the agent and its boot service to the image patch ([#11](https://github.com/contest-keeper/ck-os/issues/11)) ([e105fec](https://github.com/contest-keeper/ck-os/commit/e105fec447f3e1f35aafe23b8c9fcfbaf4b17773))
* add the ck-agent apply-config command ([#10](https://github.com/contest-keeper/ck-os/issues/10)) ([d812e7a](https://github.com/contest-keeper/ck-os/commit/d812e7a1fac2f4488489b05ba3e713530ccaedf4))
* add the contestant reset flow and a reset login ([#64](https://github.com/contest-keeper/ck-os/issues/64)) ([4b9a0ee](https://github.com/contest-keeper/ck-os/commit/4b9a0ee5c519a99e8cf5e04bf0e801a68bc75148))
* add the linux mint image profile and family-aware image publishing ([#133](https://github.com/contest-keeper/ck-os/issues/133)) ([c5bb763](https://github.com/contest-keeper/ck-os/commit/c5bb763fb3f52993ad4b1e937fec3f23548d4fe0))
* add the network menu and let contestants shut down and restart ([#78](https://github.com/contest-keeper/ck-os/issues/78)) ([9eb4c52](https://github.com/contest-keeper/ck-os/commit/9eb4c527aee41c381882f431f0db4afe7049aae5))
* add the protected image with a read-only root, dm-verity and a signed boot image ([#134](https://github.com/contest-keeper/ck-os/issues/134)) ([a710cb0](https://github.com/contest-keeper/ck-os/commit/a710cb0753dda9c4f47bf53ea756808c145788bd))
* add the XFCE desktop, accounts, autologin and the network polkit rule to the image ([#55](https://github.com/contest-keeper/ck-os/issues/55)) ([2e4f29c](https://github.com/contest-keeper/ck-os/commit/2e4f29c8aff89af69e8626c0734e5e97d19655f1))
* allow the reset login only after the organizer asks for it ([#91](https://github.com/contest-keeper/ck-os/issues/91)) ([a1fab4f](https://github.com/contest-keeper/ck-os/commit/a1fab4f1bb6375bb5c733038a7d108c7ef29ecce))
* apply the computer name, wallpaper and Firefox bookmarks at boot ([#13](https://github.com/contest-keeper/ck-os/issues/13)) ([f2ab1d5](https://github.com/contest-keeper/ck-os/commit/f2ab1d5ab422eaeb24fc449ad904518056170cb7))
* block bluetooth at boot when the settings ask for it ([#48](https://github.com/contest-keeper/ck-os/issues/48)) ([f4028ae](https://github.com/contest-keeper/ck-os/commit/f4028ae273c1b507fbef0f56dcd4156bf60ab2ae))
* block Thunderbolt, deny udisks2 and fix home modes on the stick ([#90](https://github.com/contest-keeper/ck-os/issues/90)) ([2ba03c7](https://github.com/contest-keeper/ck-os/commit/2ba03c79ca5d22b9f8d0f09cf94d4201ce565134))
* build a debian keeper os image ([#74](https://github.com/contest-keeper/ck-os/issues/74)) ([e6287bb](https://github.com/contest-keeper/ck-os/commit/e6287bb8f761c40f7e123fa7ce20611a76d7859b))
* build and publish keeper os images from ci ([c17a7a9](https://github.com/contest-keeper/ck-os/commit/c17a7a90c862ce0fee35170eb707a9411de09ed6))
* capture codeforces logins and submissions through the proxy ([#30](https://github.com/contest-keeper/ck-os/issues/30)) ([86bd6e3](https://github.com/contest-keeper/ck-os/commit/86bd6e30d52b583777f7dbc78df6f246e10fc273))
* check the computer name and Firefox settings in the VM test ([#14](https://github.com/contest-keeper/ck-os/issues/14)) ([92d01af](https://github.com/contest-keeper/ck-os/commit/92d01af8adf7ce8c92eebc63a3eeed41a8bcc8c9))
* check the uplink service in the VM test ([#17](https://github.com/contest-keeper/ck-os/issues/17)) ([7ea570f](https://github.com/contest-keeper/ck-os/commit/7ea570f89e7ded9e9837a13744a5892a72d7fa0f))
* deny the contestant every NetworkManager settings change ([#87](https://github.com/contest-keeper/ck-os/issues/87)) ([7b5b0b3](https://github.com/contest-keeper/ck-os/commit/7b5b0b36c5572314ebffc2205db3a9d8ce666869))
* enrol sticks with durable first boot keys ([591fd29](https://github.com/contest-keeper/ck-os/commit/591fd29633aea46180558e6ddab31aa8f62bb2c4))
* generate and ship the third-party licences of ck-agent ([#62](https://github.com/contest-keeper/ck-os/issues/62)) ([09748df](https://github.com/contest-keeper/ck-os/commit/09748dfa6fc60a694d1f797c887ad1ccad0f52a9))
* import reference image patch with regression tests ([#4](https://github.com/contest-keeper/ck-os/issues/4)) ([2bb6ab6](https://github.com/contest-keeper/ck-os/commit/2bb6ab6b87d49a4512b248fc9157c807ed996207))
* install Firefox, the contest toolchains and IDEs, and keep the build reproducible ([#56](https://github.com/contest-keeper/ck-os/issues/56)) ([300b76a](https://github.com/contest-keeper/ck-os/commit/300b76a27acc908a46ad9a2d1b3810dec4a4815f))
* install the Keeper files, mask list and boot lock in the built image ([#47](https://github.com/contest-keeper/ck-os/issues/47)) ([9af61a5](https://github.com/contest-keeper/ck-os/commit/9af61a53a6792c4a3da19e5c4fb3c1a3e4fc515a))
* keep a copy of every event the hub took on the stick ([#141](https://github.com/contest-keeper/ck-os/issues/141)) ([9fcc683](https://github.com/contest-keeper/ck-os/commit/9fcc68323da356887c512bfde9877e8537e03197))
* let only the services in a network slice use the network ([#93](https://github.com/contest-keeper/ck-os/issues/93)) ([dcbe4b8](https://github.com/contest-keeper/ck-os/commit/dcbe4b89c95330d81534a09ee5788bf187cb85fd))
* let the admin choose extra apps for the image ([#147](https://github.com/contest-keeper/ck-os/issues/147)) ([f85ecdc](https://github.com/contest-keeper/ck-os/commit/f85ecdc3d225076a74057448b2cb9eae3c466c74))
* let the settings allow contestants to add wi-fi networks ([#146](https://github.com/contest-keeper/ck-os/issues/146)) ([24a2071](https://github.com/contest-keeper/ck-os/commit/24a207124826a57953c5c23b3c17437f676cfa48))
* let the settings block USB storage other than the stick itself ([#115](https://github.com/contest-keeper/ck-os/issues/115)) ([9ff13a8](https://github.com/contest-keeper/ck-os/commit/9ff13a84f5d3650b2f37619c3184daba85b96a95))
* lock and resume the contestant desktop ([9bc442b](https://github.com/contest-keeper/ck-os/commit/9bc442b63c823ccf04f80ca635765e167976cda5))
* lock the kernel down and drop the serial console from published images ([#92](https://github.com/contest-keeper/ck-os/issues/92)) ([5d99276](https://github.com/contest-keeper/ck-os/commit/5d99276fb04a3f7bc97719d5c4618bcc708d27fc))
* make the stick's CA short lived and replace it before it expires ([#96](https://github.com/contest-keeper/ck-os/issues/96)) ([7275ac2](https://github.com/contest-keeper/ck-os/commit/7275ac2a700791ff9f7e5a3229f978338eb4ee9d))
* mount /tmp and /home nosuid and nodev ([#95](https://github.com/contest-keeper/ck-os/issues/95)) ([b1bf5e6](https://github.com/contest-keeper/ck-os/commit/b1bf5e655ca0251c51bff47249cd375204b76a68))
* only accept stick settings the hub signed ([#79](https://github.com/contest-keeper/ck-os/issues/79)) ([1043663](https://github.com/contest-keeper/ck-os/commit/1043663d5b7b3c81104e74ab857c26668c06b289))
* pin packages to a snapshot and make the image root filesystem reproducible ([#42](https://github.com/contest-keeper/ck-os/issues/42)) ([ca139aa](https://github.com/contest-keeper/ck-os/commit/ca139aa1c9f5446a320ba9f443f4e97c94a953c0))
* queue events on disk and send them in order to the Hub ([#18](https://github.com/contest-keeper/ck-os/issues/18)) ([e668a9b](https://github.com/contest-keeper/ck-os/commit/e668a9b1ecd5d6fea751c23f9f68f2956e914a59))
* read and apply the basic stick settings ([#8](https://github.com/contest-keeper/ck-os/issues/8)) ([1ff5fed](https://github.com/contest-keeper/ck-os/commit/1ff5fedfd76df30f6a2129b926d3bfe8320e4146))
* read the settings from the ckconfig partition and keep the efi copy as a fallback ([#59](https://github.com/contest-keeper/ck-os/issues/59)) ([262d121](https://github.com/contest-keeper/ck-os/commit/262d121b2616c89fd95c8d182dfa2a9918829e9f))
* remove ubuntu branding, add the gpl source offer and mask systemd-networkd ([#60](https://github.com/contest-keeper/ck-os/issues/60)) ([4c15399](https://github.com/contest-keeper/ck-os/commit/4c153991e0c21c9d14867d290b0d95d4b6cc5322))
* report the proxy's network history to the hub ([#31](https://github.com/contest-keeper/ck-os/issues/31)) ([9476e64](https://github.com/contest-keeper/ck-os/commit/9476e648e4b18ed32e0532858b3ee7f5f340403b))
* require the settings key list in release images ([#83](https://github.com/contest-keeper/ck-os/issues/83)) ([f413836](https://github.com/contest-keeper/ck-os/commit/f413836c89a886ee71ab497652bb775a2f6627e9))
* run signed hub commands on the stick ([#53](https://github.com/contest-keeper/ck-os/issues/53)) ([a99b1dd](https://github.com/contest-keeper/ck-os/commit/a99b1dddc9ad1abc39ab0dd1e625f4f102a6460a))
* sandbox the ck-uplink and ck-config units ([#94](https://github.com/contest-keeper/ck-os/issues/94)) ([c68db6d](https://github.com/contest-keeper/ck-os/commit/c68db6d39c09ff7b59a90d187062ba0401454eae))
* send signed heartbeats to the Hub with ck-agent uplink ([#16](https://github.com/contest-keeper/ck-os/issues/16)) ([83c832f](https://github.com/contest-keeper/ck-os/commit/83c832f267c5cee189cb897dbf8eff54795790ef))
* send the submission id and a comparable source hash from the stick ([#140](https://github.com/contest-keeper/ck-os/issues/140)) ([e32bf54](https://github.com/contest-keeper/ck-os/commit/e32bf544d05f2e78d978b2052c5add9ad622b771))
* set the ckadmin password from the settings and report squid and ck-capture ([#58](https://github.com/contest-keeper/ck-os/issues/58)) ([968f9d2](https://github.com/contest-keeper/ck-os/commit/968f9d2bb80213ef9fc8351cfd92ccf6b984c1ee))
* show the welcome text at login and make the team wallpaper appear ([#15](https://github.com/contest-keeper/ck-os/issues/15)) ([4740268](https://github.com/contest-keeper/ck-os/commit/474026836031ffb6f8ae89b08cfbf206c67add8c))
* tell the hub what a vjudge contest submit was, from the stick ([#144](https://github.com/contest-keeper/ck-os/issues/144)) ([e2e40a2](https://github.com/contest-keeper/ck-os/commit/e2e40a2c711617f7fdaa52d4485a643da52e145a))
* upload completed recordings with resumable chunks ([fb2a604](https://github.com/contest-keeper/ck-os/commit/fb2a6046810cfb88028ea1718cafa597771bd6bf))
* write the wifi connection for networkmanager at boot ([#49](https://github.com/contest-keeper/ck-os/issues/49)) ([b3848fb](https://github.com/contest-keeper/ck-os/commit/b3848fb8b5d27bc907922626cd7c7101fc89d422))


### Bug Fixes

* apply every boot step even when one fails ([#118](https://github.com/contest-keeper/ck-os/issues/118)) ([87c5b17](https://github.com/contest-keeper/ck-os/commit/87c5b17623acb0a805749f4bda50244be8fe9ae5))
* apply stick settings during keeper os boot ([9c1e58f](https://github.com/contest-keeper/ck-os/commit/9c1e58f8e80d6750182008be18243164b6084629))
* apply the e2e findings ([#148](https://github.com/contest-keeper/ck-os/issues/148)) ([509b7d8](https://github.com/contest-keeper/ck-os/commit/509b7d88175673dffd8d1da999e54c9f46fd79b1))
* ask the allowed sites for pages that are not compressed ([#34](https://github.com/contest-keeper/ck-os/issues/34)) ([9aa58f5](https://github.com/contest-keeper/ck-os/commit/9aa58f5d7e2761c58316c872130a07f04b7b44cf))
* close the small image and tools findings ([#132](https://github.com/contest-keeper/ck-os/issues/132)) ([671b8d6](https://github.com/contest-keeper/ck-os/commit/671b8d6b1107091b12b70b3c45236a53b483ef75))
* copy only a real picture as the team wallpaper ([#126](https://github.com/contest-keeper/ck-os/issues/126)) ([4411775](https://github.com/contest-keeper/ck-os/commit/44117753db3c5c8c2b8e27b5734794ca7e231d2d))
* count only a 2xx answer as delivery of an event ([#106](https://github.com/contest-keeper/ck-os/issues/106)) ([89f87ed](https://github.com/contest-keeper/ck-os/commit/89f87edad70f112fee40f519e8101fd1a0d66cce))
* end every line of the ICAP echo reply with a carriage return ([#105](https://github.com/contest-keeper/ck-os/issues/105)) ([4f9764c](https://github.com/contest-keeper/ck-os/commit/4f9764c8678856719233088e9a1589086a4e3a95))
* harden agent settings trust and key handling ([#117](https://github.com/contest-keeper/ck-os/issues/117)) ([ed6a348](https://github.com/contest-keeper/ck-os/commit/ed6a3488616394636ef65e78fe8f0028fdb752df))
* harden hub command parsing, plain http refusal and usb blocking ([#142](https://github.com/contest-keeper/ck-os/issues/142)) ([12d7df1](https://github.com/contest-keeper/ck-os/commit/12d7df15c4ce2eadb1c766eb6bef2ae684849a51))
* harden the capture server and the network log tail ([#124](https://github.com/contest-keeper/ck-os/issues/124)) ([e021fab](https://github.com/contest-keeper/ck-os/commit/e021fab9136e3e9177650abfe5df08d75fa19474))
* harden the uplink queue and refuse plain http to the Hub ([#122](https://github.com/contest-keeper/ck-os/issues/122)) ([af39fd6](https://github.com/contest-keeper/ck-os/commit/af39fd6c0012c1ede383fd97e2b7a08b4b237dda))
* keep lpadmin out of the legacy contestant reset ([#73](https://github.com/contest-keeper/ck-os/issues/73)) ([2f1730b](https://github.com/contest-keeper/ck-os/commit/2f1730ba3e6bf65d008de5c4a7f1587aad154634))
* keep the heartbeat sequence across a restart of the agent ([#19](https://github.com/contest-keeper/ck-os/issues/19)) ([0852f63](https://github.com/contest-keeper/ck-os/commit/0852f630edc420b9cc5f9dbd49977f0017cca040))
* keep the image job output writable ([c5585fc](https://github.com/contest-keeper/ck-os/commit/c5585fc7b745c1fe5df6a460f3962f53ea753711))
* keep uploading after one bad recording and allow slow links ([#123](https://github.com/contest-keeper/ck-os/issues/123)) ([883c7e9](https://github.com/contest-keeper/ck-os/commit/883c7e9e9fe9834b3587b01c5e57a574889da698))
* keep uploading recordings when a name was already uploaded ([#111](https://github.com/contest-keeper/ck-os/issues/111)) ([6413c03](https://github.com/contest-keeper/ck-os/commit/6413c03060743537f2c6e6d73ee5b0ba3066eca6))
* keep values of the settings file out of parse errors ([#127](https://github.com/contest-keeper/ck-os/issues/127)) ([2b5f959](https://github.com/contest-keeper/ck-os/commit/2b5f959a284eb8f8d1ae36653eb1fd96c63e141d))
* lock the boot menu, drop lpadmin and fail closed without the network lock ([#36](https://github.com/contest-keeper/ck-os/issues/36)) ([00a2823](https://github.com/contest-keeper/ck-os/commit/00a28233bac6c772a41816b067861c312c8ccc50))
* lock the event queue while an event is added ([#109](https://github.com/contest-keeper/ck-os/issues/109)) ([a6e3726](https://github.com/contest-keeper/ck-os/commit/a6e372620340ca6b5bae201349c13c97f146fcb4))
* patch the stock ubuntu cloud boot layout ([#76](https://github.com/contest-keeper/ck-os/issues/76)) ([67823c5](https://github.com/contest-keeper/ck-os/commit/67823c5cd6a44ef8fe439799e7287ba2b64d5cb9))
* pin the image publisher actions to commit hashes ([#77](https://github.com/contest-keeper/ck-os/issues/77)) ([f7313fb](https://github.com/contest-keeper/ck-os/commit/f7313fb197ccbf563c239da0b624f73661becd2d))
* read form field names the way the site does ([#128](https://github.com/contest-keeper/ck-os/issues/128)) ([7271080](https://github.com/contest-keeper/ck-os/commit/7271080a75cbc1d2ddae12873c950e4975a87730))
* refuse settings file as wallpaper and trim tests ([#20](https://github.com/contest-keeper/ck-os/issues/20)) ([dea87c2](https://github.com/contest-keeper/ck-os/commit/dea87c27c47a79dde3c2f0f2d7a2de56423871f2))
* replace stale squid state after a ca renewal and clean up after a team reset ([#131](https://github.com/contest-keeper/ck-os/issues/131)) ([27a35ab](https://github.com/contest-keeper/ck-os/commit/27a35ab3df8ea98685fe1564c0ff941362ead937))
* report a stopped qemu as cannot run and clear stale results ([#125](https://github.com/contest-keeper/ck-os/issues/125)) ([0ecb9c5](https://github.com/contest-keeper/ck-os/commit/0ecb9c557d844d6eddb09dc6d1399dceec655870))
* report the real recorder state and keep the event queue moving ([#21](https://github.com/contest-keeper/ck-os/issues/21)) ([55ef317](https://github.com/contest-keeper/ck-os/commit/55ef31755e0f0de956755a62a696a3d9e76ac98e))
* revert settings the admin took out ([#119](https://github.com/contest-keeper/ck-os/issues/119)) ([91fb804](https://github.com/contest-keeper/ck-os/commit/91fb8047793b37e816e1654faf9d909267c0952b))
* run the Squid CA check from a timer, not from time-sync.target ([#108](https://github.com/contest-keeper/ck-os/issues/108)) ([c308323](https://github.com/contest-keeper/ck-os/commit/c308323ab701d5c9a7d0b1271cb63d4318c6cfd8))
* send at most 100 events per flush and log a cut form ([#129](https://github.com/contest-keeper/ck-os/issues/129)) ([cbb6227](https://github.com/contest-keeper/ck-os/commit/cbb62274df09cc5a7b7280029e20d3c925439dd1))
* ship hardware firmware in the debian image ([#143](https://github.com/contest-keeper/ck-os/issues/143)) ([3d4b0e2](https://github.com/contest-keeper/ck-os/commit/3d4b0e28eea49d80449be2489a928c9fc6828493))
* stop the fake chpasswd tests from racing on the script file ([#65](https://github.com/contest-keeper/ck-os/issues/65)) ([b06588a](https://github.com/contest-keeper/ck-os/commit/b06588a433b11f6316122291c00b88b2e413af84))
* tighten self-test parsing and retry the capture queue ([#120](https://github.com/contest-keeper/ck-os/issues/120)) ([4fdd523](https://github.com/contest-keeper/ck-os/commit/4fdd5230dd0fb8a171b28936f3db4d6a90f4ec49))
* use keeper paths for team and site and drop base-image names ([#9](https://github.com/contest-keeper/ck-os/issues/9)) ([c544a38](https://github.com/contest-keeper/ck-os/commit/c544a38ff56c76873ab2bdda312ed82b2b1a3533))
* verify stick settings from ckconfig ([3d8b2e4](https://github.com/contest-keeper/ck-os/commit/3d8b2e4c95ddbd337993a40bae12a9365b3b7cc9))

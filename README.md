<img src="assets/logo.svg" alt="hachistep" width="250">

hachistep is a Pokéwalker emulator written in Rust.[^1] It aims to be accurate enough for custom firmware development, yet performant enough for everyday use.

[Download for macOS, Windows or Linux](https://github.com/lumirth/hachistep/releases/latest)

![The new window beside a Pokéwalker using the built-in Amber palette](docs/images/amber.webp)

### Features

- Simulate walking at an adjustable pace
- Connect to HeartGold and SoulSilver in melonDS[^2]
- Connect two Pokéwalkers locally
- Import and export Pokéwalker EEPROM dumps
- Save states, autosave and fast-forward
- Custom LCD palettes
- Run and debug custom Pokéwalker firmware

### Screenshots

<details>
<summary>Sending Wooper from HeartGold in melonDS</summary>

![Sending Wooper from HeartGold in melonDS to a Pokéwalker in hachistep](docs/images/heartgold.webp)

![HeartGold confirms the transfer and Wooper appears on the walker](docs/images/arrival.webp)

</details>

<details>
<summary>Linking two Pokéwalkers</summary>

![Two Pokéwalkers exchanging infrared data over Local Link](docs/images/local-link.webp)

![Both walkers after the exchange, in English and Japanese](docs/images/play.webp)

</details>

<details>
<summary>Walking and controls</summary>

![A walking Pokéwalker with the Walking tool and keyboard and gamepad controls](docs/images/controls.webp)

</details>

<details>
<summary>Custom LCD palettes</summary>

![Sentret on a custom pink and yellow LCD beside the Bubblegum palette](docs/images/bubblegum.webp)

![Custom Lagoon, Arcade and Watermelon palettes on the Pokéwalker display](docs/images/trio.webp)

</details>

### Development

[hachiware](https://github.com/lumirth/hachiware) is hachistep's sister project for end-to-end testing and benchmarking.

[Build](docs/build.md) · [CLI](docs/cli.md) · [Embed the core](docs/api.md)

> Why is it called hachistep?

Because the Pokéwalker's chip uses the H8 architecture. "Hachi" is Japanese for 8. Thus, hachistep.

[^1]: hachistep is in alpha. Or beta, I guess? The point is: it's pre-release software. But it's *good* pre-release software and should be more than suitable for all sorts of use and abuse.

[^2]: hachistep supports both stock melonDS and melonDS-IR.

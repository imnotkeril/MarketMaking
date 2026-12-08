### Total (all venues), mean over windows of the warmup-mean (base = optimistic)

| config | symbol | fills | fills vs base | notional $ | edge | adverse | markout 5s | net bps | net $ / 6 h | windows |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| optimistic | ETH | 7308 | 100 % | 248,653 | 2.003 | -3.602 | -1.599 | -1.761 | -56.8 | 5 |
| honest | ETH | 689 | 9 % | 121,658 | 4.515 | -6.406 | -1.891 | -16.021 | -189.7 | 5 |
| honest_lat20 | ETH | 941 | 13 % | 178,169 | 1.923 | -3.634 | -1.710 | -13.573 | -234.5 | 5 |
| honest_lat300 | ETH | 490 | 7 % | 93,150 | 5.183 | -7.321 | -2.138 | -17.163 | -170.6 | 5 |
| honest_nofee | ETH | 793 | 11 % | 151,764 | 4.345 | -5.947 | -1.603 | -1.801 | -31.8 | 5 |
| opt_fees | ETH | 4503 | 62 % | 148,339 | 1.944 | -3.736 | -1.791 | -13.156 | -196.1 | 5 |
| opt_latency | ETH | 3719 | 51 % | 127,928 | 4.414 | -6.244 | -1.830 | -2.797 | -43.0 | 5 |
| opt_queue | ETH | 1675 | 23 % | 333,849 | 1.913 | -3.303 | -1.389 | -1.618 | -65.8 | 5 |
| optimistic | BTC | 6754 | 100 % | 213,254 | 2.226 | -3.544 | -1.317 | -1.386 | -38.2 | 5 |
| honest | BTC | 438 | 6 % | 116,171 | 4.203 | -5.691 | -1.486 | -14.991 | -177.7 | 5 |
| honest_lat20 | BTC | 420 | 6 % | 137,459 | 2.417 | -3.664 | -1.246 | -13.484 | -189.6 | 5 |
| honest_lat300 | BTC | 270 | 4 % | 76,508 | 5.381 | -6.767 | -1.385 | -16.823 | -133.0 | 5 |
| honest_nofee | BTC | 500 | 7 % | 144,202 | 4.162 | -5.546 | -1.384 | -1.277 | -19.7 | 5 |
| opt_fees | BTC | 3638 | 54 % | 122,976 | 2.358 | -3.691 | -1.333 | -12.223 | -158.3 | 5 |
| opt_latency | BTC | 3786 | 56 % | 122,725 | 4.430 | -5.936 | -1.505 | -1.570 | -21.2 | 5 |
| opt_queue | BTC | 778 | 12 % | 270,602 | 2.235 | -3.442 | -1.206 | -1.365 | -44.9 | 5 |

### Net bps per window (mean of warmups)

| config | symbol | d23a | d23b | d26a | d26b | d27 |
|---|---|---:|---:|---:|---:|---:|
| optimistic | ETH | -2.356 | -2.976 | -1.309 | -1.373 | -0.792 |
| honest | ETH | -14.946 | -28.294 | -14.008 | -11.995 | -10.861 |
| honest_lat20 | ETH | -14.029 | -20.669 | -11.525 | -11.048 | -10.593 |
| honest_lat300 | ETH | -4.757 | -43.023 | -14.370 | -11.923 | -11.741 |
| honest_nofee | ETH | -1.502 | -3.632 | -2.321 | -1.671 | 0.120 |
| opt_fees | ETH | -13.256 | -20.078 | -11.381 | -11.151 | -9.915 |
| opt_latency | ETH | -3.784 | -5.412 | -3.528 | -1.241 | -0.020 |
| opt_queue | ETH | -1.962 | -2.521 | -1.102 | -1.436 | -1.068 |
| optimistic | BTC | -2.002 | -2.079 | -1.321 | -0.722 | -0.806 |
| honest | BTC | -15.345 | -21.993 | -13.939 | -12.261 | -11.417 |
| honest_lat20 | BTC | -13.122 | -18.526 | -12.798 | -10.796 | -12.176 |
| honest_lat300 | BTC | -14.470 | -33.400 | -13.545 | -11.231 | -11.467 |
| honest_nofee | BTC | -2.534 | -1.394 | -1.978 | -0.238 | -0.240 |
| opt_fees | BTC | -12.476 | -16.405 | -11.335 | -9.922 | -10.975 |
| opt_latency | BTC | -5.002 | -1.571 | -1.871 | -0.785 | 1.377 |
| opt_queue | BTC | -1.924 | -1.825 | -1.601 | -0.527 | -0.948 |

### Per venue (fills-weighted over all runs; fills = mean per run)

| config | symbol | venue | fills/run | edge | adverse | markout 5s | net bps |
|---|---|---|---:|---:|---:|---:|---:|
| optimistic | ETH | binance | 7049 | 1.889 | -3.688 | -1.799 | -2.233 |
| honest | ETH | binance | 617 | 3.866 | -5.008 | -1.142 | -10.966 |
| honest_lat20 | ETH | binance | 847 | 1.730 | -3.215 | -1.484 | -9.829 |
| honest_lat300 | ETH | binance | 427 | 4.498 | -5.661 | -1.165 | -9.506 |
| honest_nofee | ETH | binance | 696 | 4.049 | -5.301 | -1.254 | -2.310 |
| opt_fees | ETH | binance | 4342 | 1.742 | -3.529 | -1.786 | -10.125 |
| opt_latency | ETH | binance | 3560 | 4.280 | -5.797 | -1.517 | -3.688 |
| opt_queue | ETH | binance | 1502 | 1.808 | -3.371 | -1.562 | -1.911 |
| optimistic | ETH | coinbase | 210 | 2.708 | -4.327 | -1.617 | -1.445 |
| honest | ETH | coinbase | 58 | 7.260 | -12.370 | -5.109 | -28.128 |
| honest_lat20 | ETH | coinbase | 69 | 2.546 | -5.173 | -2.626 | -25.851 |
| honest_lat300 | ETH | coinbase | 51 | 7.761 | -13.613 | -5.852 | -23.131 |
| honest_nofee | ETH | coinbase | 80 | 7.052 | -10.834 | -3.781 | -0.470 |
| opt_fees | ETH | coinbase | 126 | 2.705 | -5.119 | -2.409 | -25.888 |
| opt_latency | ETH | coinbase | 132 | 7.055 | -12.861 | -5.806 | -0.901 |
| opt_queue | ETH | coinbase | 136 | 2.468 | -3.834 | -1.358 | -1.332 |
| optimistic | ETH | kraken | 48 | 3.811 | -5.766 | -1.954 | -6.198 |
| honest | ETH | kraken | 15 | 6.349 | -10.384 | -4.034 | -56.167 |
| honest_lat20 | ETH | kraken | 25 | 4.574 | -6.912 | -2.338 | -45.174 |
| honest_lat300 | ETH | kraken | 12 | 6.735 | -10.431 | -3.695 | -43.798 |
| honest_nofee | ETH | kraken | 17 | 6.156 | -10.395 | -4.238 | -9.026 |
| opt_fees | ETH | kraken | 35 | 4.830 | -6.284 | -1.454 | -46.131 |
| opt_latency | ETH | kraken | 27 | 5.533 | -8.946 | -3.412 | -4.463 |
| opt_queue | ETH | kraken | 37 | 3.724 | -5.274 | -1.550 | -5.227 |
| optimistic | BTC | binance | 6474 | 2.342 | -3.812 | -1.469 | -1.850 |
| honest | BTC | binance | 351 | 3.764 | -4.837 | -1.072 | -8.630 |
| honest_lat20 | BTC | binance | 331 | 2.360 | -3.670 | -1.310 | -9.273 |
| honest_lat300 | BTC | binance | 207 | 5.025 | -6.036 | -1.011 | -9.279 |
| honest_nofee | BTC | binance | 390 | 4.048 | -5.101 | -1.052 | -1.399 |
| opt_fees | BTC | binance | 3481 | 2.394 | -3.758 | -1.362 | -9.476 |
| opt_latency | BTC | binance | 3599 | 4.565 | -5.727 | -1.161 | -1.446 |
| opt_queue | BTC | binance | 605 | 2.245 | -3.664 | -1.418 | -1.717 |
| optimistic | BTC | coinbase | 183 | 3.108 | -4.857 | -1.748 | -1.213 |
| honest | BTC | coinbase | 56 | 6.127 | -9.038 | -2.910 | -28.333 |
| honest_lat20 | BTC | coinbase | 61 | 3.520 | -4.569 | -1.049 | -26.417 |
| honest_lat300 | BTC | coinbase | 38 | 6.762 | -9.327 | -2.565 | -32.708 |
| honest_nofee | BTC | coinbase | 68 | 6.103 | -9.275 | -3.172 | -1.943 |
| opt_fees | BTC | coinbase | 106 | 3.321 | -5.452 | -2.131 | -26.183 |
| opt_latency | BTC | coinbase | 120 | 6.765 | -10.959 | -4.194 | -1.847 |
| opt_queue | BTC | coinbase | 111 | 3.110 | -3.828 | -0.718 | -0.993 |
| optimistic | BTC | kraken | 97 | 2.100 | -3.602 | -1.502 | -2.638 |
| honest | BTC | kraken | 31 | 5.633 | -8.349 | -2.716 | -42.376 |
| honest_lat20 | BTC | kraken | 28 | 2.389 | -4.729 | -2.339 | -41.211 |
| honest_lat300 | BTC | kraken | 25 | 6.966 | -8.889 | -1.922 | -46.161 |
| honest_nofee | BTC | kraken | 42 | 6.399 | -8.386 | -1.987 | -0.482 |
| opt_fees | BTC | kraken | 51 | 2.567 | -4.294 | -1.726 | -40.756 |
| opt_latency | BTC | kraken | 66 | 5.682 | -8.823 | -3.141 | -5.567 |
| opt_queue | BTC | kraken | 63 | 1.927 | -3.214 | -1.287 | -2.260 |

runs per config: {'optimistic': 30, 'honest': 30, 'honest_lat20': 30, 'honest_lat300': 30, 'honest_nofee': 30, 'opt_fees': 30, 'opt_latency': 30, 'opt_queue': 30}

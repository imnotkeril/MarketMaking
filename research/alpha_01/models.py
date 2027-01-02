"""ALPHA-01 models: weighted ridge (closed form) and LightGBM, both with an inner time split for their one knob."""
import numpy as np

CLIP_Y = 20.0  # bps: training targets are winsorized (markouts have fat tails); evaluation uses the raw targets
CLIP_Z = 5.0


class Ridge:
    name = "ridge"

    def __init__(self, lam=None):
        self.lam = lam

    def _z(self, X):
        Z = (X - self.mu) / self.sd
        return np.clip(np.nan_to_num(Z), -CLIP_Z, CLIP_Z)

    def _fit(self, X, y, w, lam):
        self.mu = np.nanmean(X, 0)
        sd = np.nanstd(X, 0)
        self.sd = np.where(sd > 0, sd, 1.0)
        Z = self._z(X)
        w = w / w.mean()
        self.b0 = np.average(y, weights=w)
        Zc = Z - np.average(Z, 0, weights=w)
        A = (Zc * w[:, None]).T @ Zc + lam * len(y) * np.eye(Z.shape[1])
        self.beta = np.linalg.solve(A, (Zc * w[:, None]).T @ (y - self.b0))
        self.zmean = np.average(Z, 0, weights=w)
        return self

    def fit(self, X, y, w, Xv=None, yv=None, wv=None):
        y = np.clip(y, -CLIP_Y, CLIP_Y)
        lam = self.lam
        if lam is None and Xv is not None:
            best = None
            for cand in (1e-3, 1e-2, 1e-1, 1.0):
                self._fit(X, y, w, cand)
                e = np.average((np.clip(yv, -CLIP_Y, CLIP_Y) - self.predict(Xv)) ** 2, weights=wv)
                if best is None or e < best[0]:
                    best = (e, cand)
            lam = best[1]
        self.lam_ = lam if lam is not None else 1e-2
        return self._fit(X, y, w, self.lam_)

    def predict(self, X):
        return self.b0 + (self._z(X) - self.zmean) @ self.beta

    def spec(self, cols):
        """Fixed coefficients on raw features: pred = intercept + sum coef_i * clip((x_i - mu_i) / sd_i, +-5)."""
        return {"kind": "ridge", "intercept": float(self.b0 - self.zmean @ self.beta), "clip_z": CLIP_Z,
                "features": [{"name": c, "mu": float(m), "sd": float(s), "coef": float(b)}
                             for c, m, s, b in zip(cols, self.mu, self.sd, self.beta)]}


class GBM:
    name = "lgbm"
    PARAMS = {"objective": "regression", "learning_rate": 0.03, "num_leaves": 15, "min_data_in_leaf": 200,
              "feature_fraction": 0.8, "bagging_fraction": 0.8, "bagging_freq": 1, "lambda_l2": 10.0,
              "verbose": -1, "num_threads": 8, "seed": 7, "deterministic": True}

    def fit(self, X, y, w, Xv=None, yv=None, wv=None):
        import lightgbm as lgb
        y = np.clip(y, -CLIP_Y, CLIP_Y)
        rounds = 300
        if Xv is not None:
            dt = lgb.Dataset(X, y, weight=w)
            dv = lgb.Dataset(Xv, np.clip(yv, -CLIP_Y, CLIP_Y), weight=wv, reference=dt)
            b = lgb.train(self.PARAMS, dt, 2000, valid_sets=[dv], callbacks=[lgb.early_stopping(100, verbose=False)])
            rounds = max(b.best_iteration, 20)
        self.rounds = rounds
        self.booster = lgb.train(self.PARAMS, lgb.Dataset(X, y, weight=w), rounds)
        return self

    def predict(self, X):
        return self.booster.predict(X)


MODELS = {"ridge": Ridge, "lgbm": GBM}

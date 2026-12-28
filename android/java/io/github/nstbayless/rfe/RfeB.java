package io.github.nstbayless.rfe;

/** Rfe's turn-taker, in another process (AndroidManifest.xml) */
public class RfeB extends RfeActivity {
    @Override
    protected Class<? extends RfeActivity> other() {
        return Rfe.class;
    }
}

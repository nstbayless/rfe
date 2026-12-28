package io.github.nstbayless.rfe;

/** The one that Android starts */
public class Rfe extends RfeActivity {
    @Override
    protected Class<? extends RfeActivity> other() {
        return RfeB.class;
    }
}

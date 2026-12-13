import org.apache.lucene.analysis.standard.StandardAnalyzer;
import org.apache.lucene.document.*;
import org.apache.lucene.index.*;
import org.apache.lucene.store.ByteBuffersDirectory;
import org.apache.lucene.search.*;
public class LuceneSmoke {
    public static void main(String[] args) throws Exception {
        try (var dir = new ByteBuffersDirectory(); var analyzer = new StandardAnalyzer()) {
            try (var writer = new IndexWriter(dir, new IndexWriterConfig(analyzer))) {
                for (String text : new String[]{"Alpha beta", "beta gamma", "Alpha delta"}) {
                    Document doc = new Document();
                    doc.add(new TextField("body", text, Field.Store.YES));
                    writer.addDocument(doc);
                }
            }
            try (var reader = DirectoryReader.open(dir)) {
                var search = new IndexSearcher(reader);
                var result = search.search(new TermQuery(new Term("body", "alpha")), 10);
                if (reader.numDocs() != 3 || result.totalHits.value != 2) throw new AssertionError(result.totalHits);
                System.out.println("documents="+reader.numDocs()+" alpha="+result.totalHits.value);
            }
        }
    }
}
